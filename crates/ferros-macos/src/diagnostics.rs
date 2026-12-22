//! # Diagnostics
//!
//! Safe views of Mach state for tests that cannot use `unsafe` themselves: how many
//! port names (and send-right references) the debugger holds in its own IPC space, and
//! which exception ports a task has. Integration tests use them to show that stops do
//! not leak port rights and that detaching restores a target's exception ports.
//!
//! These read process-wide state: other threads of the calling process that create or
//! release ports at the same time change the counts.

use ferros_core::error::{DebuggerError, Result};
use ferros_core::types::{Address, ProcessId};
use libc::{c_int, mach_msg_type_number_t, mach_port_t, vm_address_t, vm_size_t};
use mach2::exception_types::EXC_MASK_ALL;
use mach2::kern_return::{KERN_INVALID_NAME, KERN_INVALID_RIGHT, KERN_SUCCESS};
use mach2::port::{MACH_PORT_DEAD, MACH_PORT_NULL, MACH_PORT_RIGHT_SEND};
use mach2::traps::mach_task_self;

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub use crate::birth::BirthEntryWrite;
use crate::error::MachError;
use crate::exception::get_exception_ports;
use crate::ffi;

/// `MACH_PORT_TYPE_SEND`: the name denotes a send right.
const MACH_PORT_TYPE_SEND: u32 = 1 << (16 + MACH_PORT_RIGHT_SEND);

/// Names and right types of every entry in this task's IPC space.
fn own_port_names() -> Result<Vec<(mach_port_t, u32)>>
{
    let mut names: *mut mach_port_t = std::ptr::null_mut();
    let mut names_count: mach_msg_type_number_t = 0;
    let mut types: *mut u32 = std::ptr::null_mut();
    let mut types_count: mach_msg_type_number_t = 0;
    // SAFETY: all four out-pointers are valid for writes; on success the kernel stores
    // two arrays in our address space, freed below.
    let kr = unsafe {
        ffi::mach_port_names(
            mach_task_self(),
            &raw mut names,
            &raw mut names_count,
            &raw mut types,
            &raw mut types_count,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }

    let count = names_count.min(types_count) as usize;
    let entries = if names.is_null() || types.is_null() {
        Vec::new()
    } else {
        // SAFETY: on success both arrays hold at least `count` initialized entries.
        let (names, types) = unsafe {
            (
                std::slice::from_raw_parts(names, count),
                std::slice::from_raw_parts(types, count),
            )
        };
        names.iter().copied().zip(types.iter().copied()).collect()
    };

    for (array, len, size) in [
        (names as vm_address_t, names_count, size_of::<mach_port_t>()),
        (types as vm_address_t, types_count, size_of::<u32>()),
    ] {
        if array != 0 && len != 0 {
            // SAFETY: the kernel allocated this array for us with `len` entries of `size`
            // bytes; it is not used after this.
            unsafe {
                let _ = ffi::vm_deallocate(mach_task_self(), array, (len as usize * size) as vm_size_t);
            }
        }
    }
    Ok(entries)
}

/// Number of port names in the calling process's own IPC space (`mach_port_names` on
/// `mach_task_self()`).
///
/// # Errors
///
/// `DebuggerError` if `mach_port_names` fails.
pub fn port_name_count() -> Result<usize>
{
    own_port_names().map(|names| names.len())
}

/// Sum of the user references of every send right in the calling process's own IPC
/// space.
///
/// Rights to the same port coalesce under one name, so a leaked send right to a port the
/// process already names (a target's task or thread port) shows up here and not in
/// [`port_name_count`].
///
/// # Errors
///
/// `DebuggerError` if `mach_port_names` or `mach_port_get_refs` fails. A name released by
/// another thread between the two calls is skipped.
pub fn send_right_references() -> Result<u64>
{
    let mut total = 0_u64;
    for (name, kind) in own_port_names()? {
        if kind & MACH_PORT_TYPE_SEND == 0 {
            continue;
        }
        let mut refs = 0_u32;
        // SAFETY: `refs` is valid for writes; a stale name only yields an error.
        let kr = unsafe { ffi::mach_port_get_refs(mach_task_self(), name, MACH_PORT_RIGHT_SEND, &raw mut refs) };
        match kr {
            KERN_SUCCESS => total += u64::from(refs),
            KERN_INVALID_NAME | KERN_INVALID_RIGHT => {}
            _ => return Err(DebuggerError::from(MachError::from(kr))),
        }
    }
    Ok(total)
}

/// User references of the send right named `name` in the calling process's own IPC
/// space. A name that is not (or no longer) a send right counts 0.
///
/// # Errors
///
/// `DebuggerError` if `mach_port_get_refs` fails for another reason.
pub fn send_right_count(name: u32) -> Result<u32>
{
    let mut refs = 0_u32;
    // SAFETY: `refs` is valid for writes; a stale name only yields an error.
    let kr = unsafe { ffi::mach_port_get_refs(mach_task_self(), name, MACH_PORT_RIGHT_SEND, &raw mut refs) };
    match kr {
        KERN_SUCCESS => Ok(refs),
        KERN_INVALID_NAME | KERN_INVALID_RIGHT => Ok(0),
        _ => Err(DebuggerError::from(MachError::from(kr))),
    }
}

/// Read `len` bytes of process `pid` exactly as they are in memory, through a task port
/// of its own (`task_for_pid`).
///
/// The backend's `read_memory` hides the traps it plants for itself; this shows them.
/// Needs the same permission as attaching. The task port is released before returning.
///
/// # Errors
///
/// `DebuggerError` if `task_for_pid` fails, or the read's error from
/// [`memory::read_memory`](crate::memory::read_memory): `Backend(NotFound)` for unmapped
/// bytes and `PermissionDenied` for unreadable ones, never the `Io` kinds it returned
/// before issue #216 (see that function for why there is no `Io` adapter).
pub fn raw_memory(pid: ProcessId, address: Address, len: usize) -> Result<Vec<u8>>
{
    with_task(pid, |task| crate::memory::read_memory(task, address, len))
}

/// Test hook: emulate a stopped thread's pthread entry and fail the selected write.
#[cfg(all(target_arch = "aarch64", any(test, feature = "test-util")))]
#[doc(hidden)]
pub fn emulate_birth_entry_with_fault(pid: ProcessId, thread: u32, fault: BirthEntryWrite) -> Result<()>
{
    emulate_birth_entry_with_faults(pid, thread, |write| {
        if write == fault {
            return Err(ferros_core::BackendError::Os {
                code: -1,
                message: format!("injected {fault:?} write failure"),
            });
        }
        Ok(())
    })
}

/// Test hook: inject errors at the write and rollback boundaries of entry emulation.
#[cfg(all(target_arch = "aarch64", any(test, feature = "test-util")))]
#[doc(hidden)]
pub fn emulate_birth_entry_with_faults(
    pid: ProcessId,
    thread: u32,
    mut check: impl FnMut(BirthEntryWrite) -> ferros_core::BackendResult<()>,
) -> Result<()>
{
    with_task(pid, |task| {
        let registers = crate::registers::read_registers_arm64(thread)?;
        crate::birth::emulate_entry_writes(task, thread, registers, |write| check(write).map_err(Into::into))
            .map_err(Into::into)
    })
}

/// Test hook: attempt a write with a rollback snapshot one byte short.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn write_with_short_snapshot(pid: ProcessId, address: Address, data: &[u8]) -> Result<()>
{
    with_task(pid, |task| crate::memory::write_with_short_snapshot(task, address, data))
}

fn with_task<T>(pid: ProcessId, operation: impl FnOnce(mach_port_t) -> Result<T>) -> Result<T>
{
    let mut task: mach_port_t = MACH_PORT_NULL;
    // SAFETY: `task` is valid for writes.
    let kr = unsafe { ffi::task_for_pid(mach_task_self(), pid.raw() as c_int, &raw mut task) };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }
    let result = operation(task);
    // SAFETY: `task` is the send right task_for_pid gave us, released once.
    unsafe {
        let _ = ffi::mach_port_deallocate(mach_task_self(), task);
    }
    result
}

/// The handler of one group of exception types, as seen from the calling process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionHandler
{
    /// No handler (`MACH_PORT_NULL`).
    None,
    /// The handler port was destroyed (`MACH_PORT_DEAD`).
    Dead,
    /// A live port, by the name of the send right this process holds for it.
    Port(u32),
}

/// One group of a task's exception ports: the exception types in `mask` share a
/// handler, behavior and thread state flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionPortInfo
{
    /// Exception mask (`EXC_MASK_*` bits) of the group.
    pub mask: u32,
    /// Handler port.
    pub handler: ExceptionHandler,
    /// Exception behavior (`EXCEPTION_*`, possibly with `MACH_EXCEPTION_CODES`).
    pub behavior: i32,
    /// Thread state flavor sent with the exception.
    pub flavor: i32,
}

/// A snapshot of a task's exception ports for `EXC_MASK_ALL`, from [`exception_ports`].
///
/// ## Comparing snapshots
///
/// Two snapshots are equal when their groups have the same masks, behaviors, flavors and
/// handlers, where a handler is `None`, `Dead` or a live port by name. The snapshot keeps
/// the send right of every live handler until it is dropped, and send rights to the same
/// port share one name in a process, so while both snapshots are alive equal names mean
/// the same port and different names mean different ports. (A name could be reused for
/// another port once its last right is released, which is why the rights are kept.)
#[derive(Debug)]
pub struct ExceptionPorts
{
    entries: Vec<ExceptionPortInfo>,
}

impl ExceptionPorts
{
    /// The groups, in the order the kernel reports them.
    #[must_use]
    pub fn entries(&self) -> &[ExceptionPortInfo]
    {
        &self.entries
    }
}

impl PartialEq for ExceptionPorts
{
    fn eq(&self, other: &Self) -> bool
    {
        self.entries == other.entries
    }
}

impl Eq for ExceptionPorts {}

impl Drop for ExceptionPorts
{
    fn drop(&mut self)
    {
        for entry in &self.entries {
            if let ExceptionHandler::Port(name) = entry.handler {
                // SAFETY: the snapshot owns one user reference of `name`, released once.
                unsafe {
                    let _ = ffi::mach_port_deallocate(mach_task_self(), name);
                }
            }
        }
    }
}

/// Snapshot the exception ports of process `pid` for `EXC_MASK_ALL`
/// (`task_for_pid` + `task_get_exception_ports`). See [`ExceptionPorts`] for what
/// comparing two snapshots means.
///
/// Needs the same permission as attaching. The task port is released before returning.
///
/// # Errors
///
/// `DebuggerError` if `task_for_pid` or `task_get_exception_ports` fails.
pub fn exception_ports(pid: ProcessId) -> Result<ExceptionPorts>
{
    let entries = with_task(pid, |task| {
        get_exception_ports(task, EXC_MASK_ALL).map_err(|kr| DebuggerError::from(MachError::from(kr)))
    })?;
    Ok(ExceptionPorts {
        entries: entries
            .into_iter()
            .map(|entry| ExceptionPortInfo {
                mask: entry.mask,
                handler: match entry.handler {
                    MACH_PORT_NULL => ExceptionHandler::None,
                    MACH_PORT_DEAD => ExceptionHandler::Dead,
                    name => ExceptionHandler::Port(name),
                },
                behavior: entry.behavior,
                flavor: entry.flavor,
            })
            .collect(),
    })
}

#[cfg(any(test, feature = "test-util"))]
/// Signal-handler observation used by the SIGCONT integration fixture. The handler
/// only performs a lock-free atomic store; printing happens on the fixture's main thread.
static SIGCONT_OBSERVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(test, feature = "test-util"))]
extern "C" fn observe_sigcont(_: libc::c_int)
{
    SIGCONT_OBSERVED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-util"))]
/// Install the integration fixture's SIGCONT observer in the calling process.
/// Not part of the supported API.
///
/// # Errors
/// Returns the OS error if the handler could not be installed.
#[doc(hidden)]
pub fn install_sigcont_observer() -> std::io::Result<()>
{
    // SAFETY: the static handler has C ABI and performs only a lock-free atomic store.
    if unsafe { libc::signal(libc::SIGCONT, observe_sigcont as *const () as libc::sighandler_t) } == libc::SIG_ERR {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Whether the fixture's SIGCONT handler has run. Not part of the supported API.
#[doc(hidden)]
#[must_use]
pub fn sigcont_observed() -> bool
{
    SIGCONT_OBSERVED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-util"))]
/// Move the calling process into a new process group of its own. Its parent, in another
/// group of the same session, keeps that group from being orphaned, so the kernel
/// delivers `SIGTSTP`, `SIGTTIN` and `SIGTTOU` to it instead of discarding them. Tests
/// only (#319).
///
/// # Errors
/// Returns the OS error of `setpgid`.
#[doc(hidden)]
pub fn enter_own_process_group() -> std::io::Result<()>
{
    // SAFETY: `setpgid` takes plain integers; 0, 0 names the caller and a new group.
    if unsafe { libc::setpgid(0, 0) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Set by the fixture's SIGTSTP observer. Tests only (#319).
static SIGTSTP_OBSERVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(test, feature = "test-util"))]
extern "C" fn observe_sigtstp(_: libc::c_int)
{
    SIGTSTP_OBSERVED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-util"))]
/// Install a SIGTSTP handler that only records that it ran, so the signal no longer
/// stops the calling process. Tests only (#319).
///
/// # Errors
/// Returns the OS error if the handler could not be installed.
#[doc(hidden)]
pub fn install_sigtstp_observer() -> std::io::Result<()>
{
    // SAFETY: the static handler has C ABI and performs only a lock-free atomic store.
    if unsafe { libc::signal(libc::SIGTSTP, observe_sigtstp as *const () as libc::sighandler_t) } == libc::SIG_ERR {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Whether the fixture's SIGTSTP handler has run. Tests only (#319).
#[doc(hidden)]
#[must_use]
pub fn sigtstp_observed() -> bool
{
    SIGTSTP_OBSERVED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-util"))]
/// Install the SIGUSR1 observer used by the signal-tracing fixture. Tests only.
#[doc(hidden)]
pub fn install_sigusr1_observer() -> std::io::Result<()>
{
    // SAFETY: the static handler only performs an atomic store.
    if unsafe { libc::signal(libc::SIGUSR1, observe_sigusr1 as *const () as libc::sighandler_t) } == libc::SIG_ERR {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(any(test, feature = "test-util"))]
static SIGUSR1_OBSERVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(any(test, feature = "test-util"))]
extern "C" fn observe_sigusr1(_: libc::c_int)
{
    use std::sync::atomic::Ordering;
    SIGUSR1_OBSERVED.store(true, Ordering::Relaxed);
    // SAFETY: pthread_self only reads the calling thread identity. The handler
    // otherwise performs lock-free atomic accesses, never allocates or locks.
    let current = unsafe { libc::pthread_self() } as usize;
    for (slot, thread) in SIGNAL_THREADS.iter().enumerate() {
        if thread.load(Ordering::Relaxed) == current {
            SIGNAL_HANDLED.fetch_or(1 << slot, Ordering::Relaxed);
        }
    }
}
#[cfg(any(test, feature = "test-util"))]
/// Whether the fixture handled SIGUSR1. Tests only.
#[doc(hidden)]
#[must_use]
pub fn sigusr1_observed() -> bool
{
    SIGUSR1_OBSERVED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-util"))]
static SIGNAL_THREADS: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];
#[cfg(any(test, feature = "test-util"))]
static SIGNAL_HANDLED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(any(test, feature = "test-util"))]
/// Register a fixture worker's identity for the SIGUSR1 observer. Tests only.
#[doc(hidden)]
pub fn register_signal_worker(slot: usize)
{
    // SAFETY: pthread_self returns the calling thread's opaque identity.
    SIGNAL_THREADS[slot].store(unsafe { libc::pthread_self() } as usize, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-util"))]
/// Bitset of registered workers whose SIGUSR1 handler ran. Tests only.
#[doc(hidden)]
#[must_use]
pub fn signal_workers_handled() -> usize
{
    SIGNAL_HANDLED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-util"))]
/// Install `handler` for SIGUSR1 in the calling process, so a fixture can own the handler
/// a test stops in. The handler must stay async-signal-safe. Tests only.
///
/// # Errors
/// Returns the OS error if the handler could not be installed.
#[doc(hidden)]
pub fn install_sigusr1_handler(handler: extern "C" fn(libc::c_int)) -> std::io::Result<()>
{
    // SAFETY: `handler` is a plain C-ABI function; installing it changes only this
    // process's disposition for SIGUSR1.
    if unsafe { libc::signal(libc::SIGUSR1, handler as *const () as libc::sighandler_t) } == libc::SIG_ERR {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Install `handler` for SIGUSR1 to run on an alternate signal stack (`sigaltstack` and
/// `SA_ONSTACK`), then call `run`. The alternate stack is a buffer in this function's
/// frame; `run` and its callees are deeper on the same stack, so a signal interrupting
/// them has an interrupted `sp` below the handler's frames. Returns only if the stack or
/// the handler could not be installed; the previous stack and disposition are then back
/// in place. If `run` unwinds, they are restored before the buffer goes away. The
/// handler must stay async-signal-safe. Tests only.
#[doc(hidden)]
#[inline(never)]
pub fn run_with_sigusr1_on_alternate_stack(handler: extern "C" fn(libc::c_int), run: fn() -> !) -> std::io::Error
{
    /// Puts back the previous alternate stack and SIGUSR1 disposition when dropped.
    struct Restore
    {
        stack: libc::stack_t,
        action: Option<libc::sigaction>,
    }

    impl Drop for Restore
    {
        fn drop(&mut self)
        {
            if let Some(action) = &self.action {
                // SAFETY: `action` was returned by `sigaction` for SIGUSR1.
                unsafe { libc::sigaction(libc::SIGUSR1, action, std::ptr::null_mut()) };
            }
            // SAFETY: `stack` was returned by `sigaltstack`; restoring it (or a disabled
            // stack) stops the kernel from using this frame's buffer.
            unsafe { libc::sigaltstack(&raw const self.stack, std::ptr::null_mut()) };
        }
    }

    let mut buffer = [0u8; libc::SIGSTKSZ];
    let alternate = libc::stack_t {
        ss_sp: buffer.as_mut_ptr().cast(),
        ss_size: buffer.len(),
        ss_flags: 0,
    };
    // SAFETY: a zeroed `stack_t` is a valid value; `sigaltstack` fills it in.
    let mut previous_stack: libc::stack_t = unsafe { std::mem::zeroed() };
    // SAFETY: `buffer` outlives every use of the alternate stack: `restore` below puts the
    // previous stack back before `buffer` is dropped, on every path out of this frame.
    if unsafe { libc::sigaltstack(&raw const alternate, &raw mut previous_stack) } != 0 {
        return std::io::Error::last_os_error();
    }
    let mut restore = Restore {
        stack: previous_stack,
        action: None,
    };
    // SAFETY: a zeroed `sigaction` is a valid value; every field used is set below.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler as *const () as libc::sighandler_t;
    action.sa_flags = libc::SA_ONSTACK;
    // SAFETY: as above; `sigaction` fills in the previous disposition.
    let mut previous_action: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: `handler` is a plain C-ABI function; installing it changes only this
    // process's disposition for SIGUSR1.
    if unsafe { libc::sigaction(libc::SIGUSR1, &raw const action, &raw mut previous_action) } != 0 {
        return std::io::Error::last_os_error();
    }
    restore.action = Some(previous_action);
    run()
}

#[cfg(any(test, feature = "test-util"))]
/// Raise SIGUSR1 on the calling fixture worker. Tests only.
#[doc(hidden)]
pub fn raise_sigusr1() -> std::io::Result<()>
{
    // SAFETY: SIGUSR1 is installed by the fixture before workers start.
    if unsafe { libc::raise(libc::SIGUSR1) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Send SIGUSR1 to the thread named by a live thread port held by the debugger. Tests only.
#[doc(hidden)]
pub fn send_sigusr1(thread: ferros_core::ThreadId) -> std::io::Result<()>
{
    let port = mach_port_t::try_from(thread.raw()).map_err(std::io::Error::other)?;
    // SAFETY: the syscall takes no pointers; the kernel validates the port name, so a
    // wrong ThreadId yields an error or a signal to some other thread, never UB.
    if unsafe { ffi::__pthread_kill(port, libc::SIGUSR1) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(any(test, feature = "test-util"))]
/// How many threads the process `pid` has, from `proc_pidinfo(PROC_PIDTASKINFO)`, which
/// needs no task port; `None` if it cannot be read. Tests only.
#[doc(hidden)]
#[must_use]
pub fn thread_count(pid: ProcessId) -> Option<usize>
{
    // SAFETY: zero is a valid bit pattern for this plain C struct.
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = crate::conv::size_of_c_int::<libc::proc_taskinfo>();
    // SAFETY: `info` is writable for `size` bytes and outlives the call.
    let written = unsafe { libc::proc_pidinfo(pid.raw() as c_int, libc::PROC_PIDTASKINFO, 0, (&raw mut info).cast(), size) };
    (written == size).then(|| usize::try_from(info.pti_threadnum).unwrap_or(0))
}

#[cfg(any(test, feature = "test-util"))]
/// Send SIGUSR1 to the `index`th thread (in Mach's task thread order, main first) of
/// the process `pid`, which the debugger need not hold a right to. Returns how many
/// threads the process had. Tests only.
///
/// # Errors
/// Returns the Mach error if the task port or thread list cannot be read, an
/// `InvalidArgument` error if there is no such thread, or the `__pthread_kill` error.
#[doc(hidden)]
pub fn send_sigusr1_to_thread(pid: ProcessId, index: usize) -> Result<usize>
{
    let mut task = MACH_PORT_NULL;
    // SAFETY: `task` is writable; the acquired send right is released below.
    let kr = unsafe { ffi::task_for_pid(mach_task_self(), pid.raw() as c_int, &raw mut task) };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }
    let result = crate::threads::ThreadManager::refresh_thread_list(task, &[]).and_then(|threads| {
        let sent = match threads.get(index) {
            // SAFETY: refresh_thread_list retained this tracee thread right; the syscall
            // takes no pointers.
            Some(&port) if unsafe { ffi::__pthread_kill(port, libc::SIGUSR1) } == 0 => Ok(threads.len()),
            Some(_) => Err(DebuggerError::Io(std::io::Error::last_os_error())),
            None => Err(DebuggerError::InvalidArgument(format!(
                "process {pid} has {} threads, not {}",
                threads.len(),
                index.saturating_add(1)
            ))),
        };
        for port in threads {
            // SAFETY: refresh_thread_list returned one owned send right per entry.
            unsafe {
                let _ = ffi::mach_port_deallocate(mach_task_self(), port);
            }
        }
        sent
    });
    // SAFETY: release the task_for_pid send right exactly once.
    unsafe {
        let _ = ffi::mach_port_deallocate(mach_task_self(), task);
    }
    result
}

#[cfg(any(test, feature = "test-util"))]
/// Read a byte on the stepping fixture's blocking socket. Tests break on the
/// SVC in the exported function so the syscall is the first instruction of the step.
#[cfg(target_arch = "aarch64")]
#[doc(hidden)]
pub fn read_step_fixture_byte(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u8>
{
    use std::os::fd::AsRawFd;

    #[unsafe(naked)]
    #[unsafe(no_mangle)]
    unsafe extern "C" fn ferros_step_fixture_read(_fd: libc::c_int, _byte: *mut u8) -> i64
    {
        core::arch::naked_asm!(
            "mov x2, #1",
            "mov x16, #3", // Darwin SYS_read
            "svc #0x80",
            "cneg x0, x0, cs", // Negate errno if the kernel set carry.
            "ret",
        );
    }

    let mut byte = 0;
    loop {
        // SAFETY: the socket stays open and the one-byte destination is writable.
        match unsafe { ferros_step_fixture_read(stream.as_raw_fd(), &raw mut byte) } {
            1 => return Ok(byte),
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            code if code == -i64::from(libc::EINTR) => {}
            code => {
                return Err(i32::try_from(-code).map_or_else(
                    |_| std::io::Error::other(format!("read failed with {code}")),
                    std::io::Error::from_raw_os_error,
                ));
            }
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
/// The Mach thread port a backend thread id names: the backend's ids are 32-bit port names.
fn thread_port(thread: ferros_core::ThreadId) -> Result<mach_port_t>
{
    mach_port_t::try_from(thread.raw())
        .map_err(|_| DebuggerError::InvalidArgument(format!("thread {} is not a port name", thread.raw())))
}

#[cfg(any(test, feature = "test-util"))]
/// Read MDSCR_EL1.SS using a thread port held by the debugger. Tests only.
///
/// # Errors
/// Returns the Mach error if the name is invalid or the state cannot be read.
#[doc(hidden)]
pub fn single_step_enabled(thread: ferros_core::ThreadId) -> Result<bool>
{
    #[cfg(target_arch = "aarch64")]
    {
        let port = thread_port(thread)?;
        crate::registers::single_step_enabled(port)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = thread;
        Err(DebuggerError::InvalidArgument("single-step diagnostics require arm64".into()))
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Set MDSCR_EL1.SS of a running tracee thread behind the backend's back, so the kernel
/// raises a real single-step exception no resume asked for. The kernel clears the bit
/// when it raises the exception (see [`single_step_enabled`]). Tests only.
///
/// # Errors
/// `InvalidArgument` if the name is no thread port or its debug state cannot be written.
#[doc(hidden)]
pub fn raise_stray_step(thread: ferros_core::ThreadId) -> Result<()>
{
    if crate::exception::set_single_step_while_suspended(thread_port(thread)?, true) {
        Ok(())
    } else {
        Err(DebuggerError::InvalidArgument(format!(
            "cannot set the single-step bit of thread {thread}"
        )))
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Read THREAD_BASIC_INFO's per-thread suspend count, excluding task suspensions.
/// The debugger must still own the supplied thread port. Tests only.
///
/// # Errors
/// Returns the Mach error if the thread info cannot be read.
#[doc(hidden)]
pub fn thread_suspend_count(thread: ferros_core::ThreadId) -> Result<i32>
{
    thread_basic_state(thread).map(|info| info.suspend_count)
}

#[cfg(any(test, feature = "test-util"))]
/// Whether Mach reports the tracee thread waiting in the kernel. Tests only.
#[doc(hidden)]
pub fn thread_is_waiting(thread: ferros_core::ThreadId) -> Result<bool>
{
    const TH_STATE_WAITING: i32 = 3;
    thread_basic_state(thread).map(|info| info.run_state == TH_STATE_WAITING)
}

#[cfg(any(test, feature = "test-util"))]
/// A thread's basic Mach scheduling state, sampled without suspending it. Tests only.
#[doc(hidden)]
#[derive(Debug)]
pub struct ThreadBasicState
{
    /// Per-thread suspend count, excluding task suspensions.
    pub suspend_count: i32,
    /// Mach THREAD_BASIC_INFO run_state.
    pub run_state: i32,
    /// Mach THREAD_BASIC_INFO flags.
    pub flags: i32,
}

#[cfg(any(test, feature = "test-util"))]
fn thread_basic_state(thread: ferros_core::ThreadId) -> Result<ThreadBasicState>
{
    // `struct thread_basic_info`: user_time and system_time (two time_value_t pairs),
    // then cpu_usage, policy, run_state, flags, suspend_count and sleep_time.
    const THREAD_BASIC_INFO: libc::natural_t = 3;
    const THREAD_BASIC_INFO_COUNT: mach_msg_type_number_t = 10;
    const SUSPEND_COUNT: usize = 8;
    let mut info = [0_i32; THREAD_BASIC_INFO_COUNT as usize];
    let port = thread_port(thread)?;
    let mut count = THREAD_BASIC_INFO_COUNT;
    // SAFETY: `info` holds exactly THREAD_BASIC_INFO_COUNT integer_t words.
    let kr = unsafe { ffi::thread_info(port, THREAD_BASIC_INFO, info.as_mut_ptr(), &raw mut count) };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }
    if (count as usize) <= SUSPEND_COUNT {
        return Err(DebuggerError::InvalidArgument(format!(
            "thread_info returned {count} words, too few for suspend_count"
        )));
    }
    Ok(ThreadBasicState {
        suspend_count: info[SUSPEND_COUNT],
        run_state: info[6],
        flags: info[7],
    })
}

#[cfg(any(test, feature = "test-util"))]
/// Independent task and per-thread samples; errors preserve other successful samples.
#[doc(hidden)]
#[derive(Debug)]
pub struct ProcessSuspendCounts
{
    /// Task suspend count, including any BSD job-control suspension.
    pub task: Result<i32>,
    /// Per-thread samples, or the thread-enumeration error.
    pub threads: Result<Vec<Result<ThreadBasicState>>>,
}

#[cfg(any(test, feature = "test-util"))]
/// Snapshot task and per-thread suspend counts without attaching or stopping the
/// process. Used after release timeouts, before cleanup destroys the evidence.
/// Counts are sampled separately and can change while the process runs. Tests only.
///
/// # Errors
/// Returns an error if the task port cannot be acquired. Individual sampling errors
/// are retained in the snapshot.
#[doc(hidden)]
pub fn process_suspend_counts(pid: ProcessId) -> Result<ProcessSuspendCounts>
{
    use mach2::task::task_info;
    use mach2::task_info::{MACH_TASK_BASIC_INFO, MACH_TASK_BASIC_INFO_COUNT, mach_task_basic_info};

    let mut task = MACH_PORT_NULL;
    // SAFETY: `task` is writable; the acquired send right is released below.
    let kr = unsafe { ffi::task_for_pid(mach_task_self(), pid.raw() as c_int, &raw mut task) };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }
    let result = {
        let mut info = mach_task_basic_info::default();
        let mut count = MACH_TASK_BASIC_INFO_COUNT;
        // SAFETY: `info` holds MACH_TASK_BASIC_INFO_COUNT words and outlives the call.
        let kr = unsafe { task_info(task, MACH_TASK_BASIC_INFO, (&raw mut info).cast(), &raw mut count) };
        let task_count = if kr == KERN_SUCCESS {
            Ok(info.suspend_count)
        } else {
            Err(DebuggerError::from(MachError::from(kr)))
        };
        let counts = crate::threads::ThreadManager::refresh_thread_list(task, &[]).map(|threads| {
            let counts = threads
                .iter()
                .map(|&port| thread_basic_state(ferros_core::ThreadId::from(u64::from(port))))
                .collect();
            for port in threads {
                // SAFETY: refresh_thread_list returned one owned send right per entry.
                unsafe {
                    let _ = ffi::mach_port_deallocate(mach_task_self(), port);
                }
            }
            counts
        });
        Ok(ProcessSuspendCounts {
            task: task_count,
            threads: counts,
        })
    };
    // SAFETY: release the task_for_pid send right exactly once, on all paths.
    unsafe {
        let _ = ffi::mach_port_deallocate(mach_task_self(), task);
    }
    result
}

#[cfg(any(test, feature = "test-util"))]
/// One thread of a running process, sampled by [`thread_suspend_states`].
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadSuspendState
{
    /// System-wide unique id, as [`thread_unique_id`] returns it.
    pub unique_id: u64,
    /// Per-thread suspend count, excluding task suspensions.
    pub suspend_count: i32,
}

#[cfg(any(test, feature = "test-util"))]
/// Each thread of `pid` with its unique id and suspend count, without stopping the
/// process. Threads sampled while the list changes may be missing. Tests use it to see a
/// newborn thread held by the debugger instead of waiting a fixed time. Tests only.
///
/// # Errors
/// Returns the Mach error if the task port or thread list cannot be read, or the first
/// error reading one thread's id or state.
#[doc(hidden)]
pub fn thread_suspend_states(pid: ProcessId) -> Result<Vec<ThreadSuspendState>>
{
    let mut task = MACH_PORT_NULL;
    // SAFETY: `task` is writable; the acquired send right is released below.
    let kr = unsafe { ffi::task_for_pid(mach_task_self(), pid.raw() as c_int, &raw mut task) };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }
    let result = crate::threads::ThreadManager::refresh_thread_list(task, &[]).and_then(|threads| {
        let states = threads
            .iter()
            .map(|&port| {
                let thread = ferros_core::ThreadId::from(u64::from(port));
                Ok(ThreadSuspendState {
                    unique_id: thread_unique_id(thread)?,
                    suspend_count: thread_basic_state(thread)?.suspend_count,
                })
            })
            .collect();
        for port in threads {
            // SAFETY: refresh_thread_list returned one owned send right per entry.
            unsafe {
                let _ = ffi::mach_port_deallocate(mach_task_self(), port);
            }
        }
        states
    });
    // SAFETY: release the task_for_pid send right exactly once, on all paths.
    unsafe {
        let _ = ffi::mach_port_deallocate(mach_task_self(), task);
    }
    result
}

#[cfg(any(test, feature = "test-util"))]
/// The calling thread's system-wide unique id (`pthread_threadid_np`), for fixtures
/// that report which worker is which. Tests only.
#[doc(hidden)]
#[must_use]
pub fn current_thread_unique_id() -> u64
{
    let mut id = 0_u64;
    // SAFETY: pthread_self names the calling thread; `id` is valid for writes.
    let rc = unsafe { libc::pthread_threadid_np(libc::pthread_self(), &raw mut id) };
    assert_eq!(rc, 0, "pthread_threadid_np failed");
    id
}

#[cfg(any(test, feature = "test-util"))]
/// The system-wide unique id of a target thread whose port the debugger holds
/// (`THREAD_IDENTIFIER_INFO`), matching [`current_thread_unique_id`] in the target.
/// Tests only.
///
/// # Errors
/// Returns the Mach error if the thread info cannot be read.
#[doc(hidden)]
pub fn thread_unique_id(thread: ferros_core::ThreadId) -> Result<u64>
{
    // `struct thread_identifier_info`: thread_id, thread_handle, dispatch_qaddr (u64 each).
    const THREAD_IDENTIFIER_INFO: libc::natural_t = 4;
    const THREAD_IDENTIFIER_INFO_COUNT: mach_msg_type_number_t = 6;
    let mut info = [0_u64; 3];
    let port = thread_port(thread)?;
    let mut count = THREAD_IDENTIFIER_INFO_COUNT;
    // SAFETY: `info` is 24 bytes, exactly THREAD_IDENTIFIER_INFO_COUNT natural_t words.
    let kr = unsafe {
        ffi::thread_info(
            port,
            THREAD_IDENTIFIER_INFO,
            info.as_mut_ptr().cast::<c_int>(),
            &raw mut count,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(DebuggerError::from(MachError::from(kr)));
    }
    if count < 2 {
        return Err(DebuggerError::InvalidArgument(format!(
            "thread_info returned {count} words, too few for thread_id"
        )));
    }
    Ok(info[0])
}

/// `(thread_get_state, thread_set_state)` calls the backend's register code has made in
/// this process so far (general, NEON, and debug state). Process-wide: take the difference
/// of two readings while no other debugger in the process is working. Tests only.
#[doc(hidden)]
#[must_use]
pub fn thread_state_calls() -> (u64, u64)
{
    crate::registers::ipc_counts::snapshot()
}

#[cfg(all(test, target_arch = "aarch64"))]
mod thread_state_call_tests
{
    /// `thread_state_calls` reports the register module's counts, gets first.
    #[test]
    fn thread_state_calls_reports_the_register_counters()
    {
        let (gets, sets) = super::thread_state_calls();
        crate::registers::note_get_state();
        let (gets_after, _) = super::thread_state_calls();
        crate::registers::note_set_state();
        let (_, sets_after) = super::thread_state_calls();
        assert!(gets_after > gets, "a get did not reach thread_state_calls");
        assert!(sets_after > sets, "a set did not reach thread_state_calls");
    }
}
