//! # macOS Debug Register Manipulation
//!
//! Functions to read and write CPU debug registers for hardware single-step
//! ([`set_single_step`]), and hardware watchpoints and execution breakpoints
//! (`set_thread_debug`, `set_task_debug`).
//!
//! ## Flavors
//!
//! - **ARM64**: `ARM_DEBUG_STATE64` (flavor 15) - `MDSCR_EL1.SS`, the watchpoint value and
//!   control registers `DBGWVR<n>_EL1` / `DBGWCR<n>_EL1`, and the breakpoint value and
//!   control registers `DBGBVR<n>_EL1` / `DBGBCR<n>_EL1`
//!
//! ## See Also
#![cfg_attr(target_arch = "aarch64", doc = "- [`super::arm64`] for general-purpose ARM64 registers")]

use ferros_core::backend::{HardwareWatchpoint, WatchAccess};
#[cfg(not(target_arch = "aarch64"))]
use ferros_core::error::DebuggerError;
use ferros_core::error::Result;
use ferros_core::types::Address;
use ferros_core::{BackendError, BackendResult};
#[cfg(target_arch = "aarch64")]
use libc::natural_t;
use libc::thread_act_t;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use mach2::kern_return::KERN_SUCCESS;

#[cfg(target_arch = "aarch64")]
use crate::error::mach_failure;
#[cfg(target_arch = "aarch64")]
use crate::{constants, ffi};

#[cfg(target_arch = "aarch64")]
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ArmDebugState64
{
    bvr: [u64; 16],
    bcr: [u64; 16],
    wvr: [u64; 16],
    wcr: [u64; 16],
    mdscr_el1: u64,
}

/// The software-step bit of `MDSCR_EL1` (bit 0, `SS`).
#[cfg(target_arch = "aarch64")]
const MDSCR_EL1_SS: u64 = 1;

#[cfg(target_arch = "aarch64")]
impl ArmDebugState64
{
    /// Whether the state steps, or enables a watchpoint or breakpoint. XNU keeps no debug
    /// state for a thread otherwise.
    fn enables_anything(&self) -> bool
    {
        self.mdscr_el1 & MDSCR_EL1_SS != 0
            || self.bcr.iter().any(|control| control & BCR_ENABLE != 0)
            || self.wcr.iter().any(|control| control & WCR_ENABLE != 0)
    }
}

/// Set (`enabled`) or clear the hardware single-step bit of `thread`.
///
/// On arm64 this reads `ARM_DEBUG_STATE64` (flavor 15) with `thread_get_state`, sets or
/// clears `MDSCR_EL1.SS` (bit 0) and writes the state back with `thread_set_state`,
/// keeping the rest of the debug state unchanged; a thread that already has a debug state
/// (a watchpoint is set) gets an empty one first, so that the CPU loads the new one (see
/// `replace_debug_state`). Loading it, XNU also sets `PSTATE.SS` in the thread's saved user
/// state, so once the thread next returns to user mode it executes exactly one instruction
/// and then takes a software-step exception. The kernel (`handle_sw_step_debug` in `osfmk/arm64/sleh.c`) clears the bit
/// again before it raises `EXC_BREAKPOINT` with codes `[EXC_ARM_BREAKPOINT, 0]`, which
/// the exception loop reports as `StopEvent::SingleStep`.
///
/// The thread must be stopped (suspended, or the whole task suspended). Clearing a bit
/// that is already clear is harmless; the state is written back every time.
///
/// ## Errors
///
/// - `DebuggerError::Backend` keeping the `kern_return_t` (or `DebuggerError::PermissionDenied` for
///   `KERN_PROTECTION_FAILURE`) if `thread_get_state()` or
///   `thread_set_state()` fails (for example `Os { code: KERN_INVALID_ARGUMENT }` once the
///   thread has exited).
/// - `InvalidArgument` on non-arm64 builds, where single-step is not implemented.
pub fn set_single_step(thread: thread_act_t, enabled: bool) -> Result<()>
{
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (thread, enabled);
        Err(DebuggerError::InvalidArgument(
            "single-step is only supported on arm64 macOS".to_string(),
        ))
    }
    #[cfg(target_arch = "aarch64")]
    {
        let current = read_debug_state(thread)?;
        let mut state = current;
        // Written back even when `MDSCR_EL1.SS` already has the wanted value: the kernel
        // clears the bit of a completed step only in memory, and the write is what makes
        // it load the cleared bit (#992, and `replace_debug_state`).
        if enabled {
            state.mdscr_el1 |= MDSCR_EL1_SS;
        } else {
            state.mdscr_el1 &= !MDSCR_EL1_SS;
        }
        replace_debug_state(thread, &current, &state)
    }
}

/// `thread`'s `ARM_DEBUG_STATE64`: all zero if the kernel holds no debug state for it.
#[cfg(target_arch = "aarch64")]
fn read_debug_state(thread: thread_act_t) -> Result<ArmDebugState64>
{
    let mut state = ArmDebugState64::default();
    let mut count = constants::ARM_DEBUG_STATE64_COUNT;
    super::note_get_state();
    // SAFETY: `state` is a correctly sized, writable `ARM_DEBUG_STATE64` buffer of
    // `count` natural_t words that outlives the call; `thread` is a thread send right
    // the caller holds, and the kernel validates it.
    let kr = unsafe {
        ffi::thread_get_state(
            thread,
            constants::ARM_DEBUG_STATE64,
            (&raw mut state).cast::<natural_t>(),
            &raw mut count,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(mach_failure("thread_get_state", kr).into());
    }
    super::check_state_count("ARM_DEBUG_STATE64", constants::ARM_DEBUG_STATE64_COUNT, count)?;
    Ok(state)
}

/// Give the stopped `thread`, whose debug state is `current`, the debug state `wanted`, so
/// that the CPU it runs on next loads it.
///
/// On the way back to user mode XNU loads a thread's debug state into the CPU only if the
/// thread's `DebugData` pointer differs from the one that CPU loaded last
/// (`return_to_user` in `osfmk/arm64/locore.s`); it does not compare the contents. Writing
/// a new state over an old one changes `DebugData` in place, so a thread that returns to
/// the CPU it last ran on keeps the old registers: a step that never traps, a completed
/// step that traps again, a watchpoint that is missed or still stops after its removal
/// (#1430).
///
/// So a thread that has a debug state is given an empty one first, which makes the kernel
/// free `DebugData` (`machine_thread_set_state` in `osfmk/arm64/status.c`), and the wanted
/// one then allocates another. A CPU holds a reference to the one it loaded, so the new one
/// cannot get the same address while any CPU could take it for loaded.
///
/// If the second write fails, the thread is left without a debug state. The kernel refuses
/// it only for a thread that has ended or a state this module does not write.
#[cfg(target_arch = "aarch64")]
fn replace_debug_state(thread: thread_act_t, current: &ArmDebugState64, wanted: &ArmDebugState64) -> Result<()>
{
    // Not whether anything is enabled: a completed step leaves its `DebugData` in place
    // with the bit cleared, and the mode bits XNU sets in every control register show it.
    let has_debug_data = *current != ArmDebugState64::default();
    if has_debug_data && wanted.enables_anything() {
        write_debug_state(thread, &ArmDebugState64::default())?;
    }
    write_debug_state(thread, wanted)
}

/// `thread_set_state` of `ARM_DEBUG_STATE64`. Only [`replace_debug_state`] may call it.
#[cfg(target_arch = "aarch64")]
fn write_debug_state(thread: thread_act_t, state: &ArmDebugState64) -> Result<()>
{
    super::note_set_state();
    // SAFETY: `state` is a correctly sized, readable `ARM_DEBUG_STATE64` buffer that
    // outlives the call; `thread` is a thread send right the caller holds, and the kernel
    // validates it.
    let kr = unsafe {
        ffi::thread_set_state(
            thread,
            constants::ARM_DEBUG_STATE64,
            std::ptr::from_ref(state).cast::<natural_t>(),
            constants::ARM_DEBUG_STATE64_COUNT,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(mach_failure("thread_set_state", kr).into());
    }
    Ok(())
}

/// Most watchpoints `ARM_DEBUG_STATE64` holds; the hardware may have fewer
/// (`hw.optional.watchpoint`).
pub(crate) const MAX_WATCHPOINTS: usize = 16;

/// How many hardware watchpoints this machine has: `hw.optional.watchpoint`, capped at
/// [`MAX_WATCHPOINTS`]; 0 when it cannot be read.
pub(crate) fn hardware_watchpoint_slots() -> usize
{
    let mut count: u32 = 0;
    let mut size = std::mem::size_of::<u32>();
    // SAFETY: the name is NUL-terminated, and `count`/`size` describe a writable `u32`.
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.optional.watchpoint".as_ptr(),
            (&raw mut count).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size != std::mem::size_of::<u32>() {
        return 0;
    }
    usize::try_from(count).map_or(0, |count| count.min(MAX_WATCHPOINTS))
}

/// Most execution breakpoints `ARM_DEBUG_STATE64` holds; the hardware may have fewer
/// (`hw.optional.breakpoint`).
pub(crate) const MAX_BREAKPOINTS: usize = 16;

/// How many hardware execution breakpoints this machine has: `hw.optional.breakpoint`,
/// capped at [`MAX_BREAKPOINTS`]; 0 when it cannot be read.
pub(crate) fn hardware_breakpoint_slots() -> usize
{
    let mut count: u32 = 0;
    let mut size = std::mem::size_of::<u32>();
    // SAFETY: the name is NUL-terminated, and `count`/`size` describe a writable `u32`.
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.optional.breakpoint".as_ptr(),
            (&raw mut count).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size != std::mem::size_of::<u32>() {
        return 0;
    }
    usize::try_from(count).map_or(0, |count| count.min(MAX_BREAKPOINTS))
}

/// `DBGBCR_EL1.E`: the breakpoint is enabled.
const BCR_ENABLE: u64 = 1;
/// `DBGBCR_EL1.PMC` = `0b10`: match EL0 (user) execution only. XNU forces it anyway.
const BCR_EL0: u64 = 0b10 << 1;
/// `DBGBCR_EL1.BAS` = `0b1111`: match the whole A64 instruction at the address.
const BCR_BAS_A64: u64 = 0b1111 << 5;

/// One programmed execution breakpoint: its `DBGBVR` (instruction address) and `DBGBCR`
/// values. `DBGBCR.BT` is 0: an unlinked instruction address match.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BreakRegisters
{
    pub(crate) value: u64,
    pub(crate) control: u64,
}

/// Encode an execution breakpoint at each of `addresses`, one per slot, checking that they
/// fit in `slots` and that each is an A64 instruction address (4-byte aligned).
///
/// ## Errors
///
/// `BackendError::Unsupported` for too many breakpoints or an unaligned address.
pub(crate) fn encode_breakpoints(addresses: &[Address], slots: usize) -> BackendResult<Vec<BreakRegisters>>
{
    if addresses.len() > slots.min(MAX_BREAKPOINTS) {
        return Err(BackendError::Unsupported(format!(
            "{} hardware breakpoints requested, but the hardware has {slots}",
            addresses.len()
        )));
    }
    addresses
        .iter()
        .map(|address| {
            let address = address.value();
            if address & 3 != 0 {
                return Err(BackendError::Unsupported(format!(
                    "cannot set a hardware breakpoint at {address:#x}: an arm64 instruction address is 4-byte aligned"
                )));
            }
            Ok(BreakRegisters {
                value: address,
                control: BCR_ENABLE | BCR_EL0 | BCR_BAS_A64,
            })
        })
        .collect()
}

/// The watchpoints and execution breakpoints a process's debug registers hold, encoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DebugRegisters
{
    pub(crate) watchpoints: Vec<WatchRegisters>,
    pub(crate) breakpoints: Vec<BreakRegisters>,
}

/// `DBGWCR_EL1.E`: the watchpoint is enabled.
const WCR_ENABLE: u64 = 1;
/// `DBGWCR_EL1.PAC` = `0b10`: match EL0 (user) accesses only. XNU forces it anyway.
const WCR_EL0: u64 = 0b10 << 1;
/// `DBGWCR_EL1.LSC` = `0b01`: match loads.
const WCR_LOAD: u64 = 0b01 << 3;
/// `DBGWCR_EL1.LSC` = `0b10`: match stores.
const WCR_STORE: u64 = 0b10 << 3;
/// First bit of `DBGWCR_EL1.BAS`, the byte-address-select mask of the 8-byte block.
const WCR_BAS_SHIFT: u32 = 5;

/// One programmed watchpoint: its `DBGWVR` (8-byte-aligned block) and `DBGWCR` values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WatchRegisters
{
    pub(crate) value: u64,
    pub(crate) control: u64,
}

/// Encode `watchpoints` for the debug registers, one per slot, checking that they fit in
/// `slots` and that each covers 1 to 8 bytes of one 8-byte-aligned block (what a byte
/// address select can say).
///
/// ## Errors
///
/// `BackendError::Unsupported` for too many watchpoints or one the hardware cannot express.
pub(crate) fn encode_watchpoints(watchpoints: &[HardwareWatchpoint], slots: usize) -> BackendResult<Vec<WatchRegisters>>
{
    if watchpoints.len() > slots.min(MAX_WATCHPOINTS) {
        return Err(BackendError::Unsupported(format!(
            "{} hardware watchpoints requested, but the hardware has {slots}",
            watchpoints.len()
        )));
    }
    watchpoints
        .iter()
        .map(|watchpoint| {
            let address = watchpoint.address.value();
            let offset = address & 7;
            let len = u64::from(watchpoint.len);
            if len == 0 || offset + len > 8 {
                return Err(BackendError::Unsupported(format!(
                    "cannot watch {len} bytes at {address:#x}: a hardware watchpoint watches 1 to 8 bytes within one \
                     8-byte-aligned block"
                )));
            }
            let select = ((1_u64 << len) - 1) << offset;
            let access = match watchpoint.access {
                WatchAccess::Read => WCR_LOAD,
                WatchAccess::Write => WCR_STORE,
                WatchAccess::ReadWrite => WCR_LOAD | WCR_STORE,
            };
            Ok(WatchRegisters {
                value: address & !7,
                control: WCR_ENABLE | WCR_EL0 | access | (select << WCR_BAS_SHIFT),
            })
        })
        .collect()
}

/// Program `registers` (from [`encode_watchpoints`] and [`encode_breakpoints`]) into
/// `thread`'s debug registers, clearing every other watchpoint and breakpoint slot and
/// keeping `MDSCR_EL1`.
///
/// The thread must be stopped.
///
/// ## Errors
///
/// As for [`set_single_step`].
pub(crate) fn set_thread_debug(thread: thread_act_t, registers: &DebugRegisters) -> Result<()>
{
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (thread, registers);
        Err(DebuggerError::InvalidArgument(
            "watchpoints are only supported on arm64 macOS".to_string(),
        ))
    }
    #[cfg(target_arch = "aarch64")]
    {
        let current = read_debug_state(thread)?;
        let mut state = current;
        fill(&mut state, registers);
        replace_debug_state(thread, &current, &state)
    }
}

/// Program `registers` as `task`'s task-wide debug state, which XNU copies into every
/// thread the task creates afterwards.
///
/// ## Errors
///
/// `DebuggerError::Backend` keeping the `kern_return_t` if `task_set_state` fails.
pub(crate) fn set_task_debug(task: libc::mach_port_t, registers: &DebugRegisters) -> Result<()>
{
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (task, registers);
        Err(DebuggerError::InvalidArgument(
            "watchpoints are only supported on arm64 macOS".to_string(),
        ))
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mut state = ArmDebugState64::default();
        fill(&mut state, registers);
        // SAFETY: `state` is a correctly sized `ARM_DEBUG_STATE64` buffer that outlives the
        // call; `task` is a task send right the caller holds.
        let kr = unsafe {
            ffi::task_set_state(
                task,
                constants::ARM_DEBUG_STATE64,
                (&raw const state).cast::<natural_t>(),
                constants::ARM_DEBUG_STATE64_COUNT,
            )
        };
        if kr != KERN_SUCCESS {
            return Err(mach_failure("task_set_state", kr).into());
        }
        Ok(())
    }
}

#[cfg(target_arch = "aarch64")]
fn fill(state: &mut ArmDebugState64, registers: &DebugRegisters)
{
    state.wvr = [0; 16];
    state.wcr = [0; 16];
    for (slot, watchpoint) in registers.watchpoints.iter().take(MAX_WATCHPOINTS).enumerate() {
        state.wvr[slot] = watchpoint.value;
        state.wcr[slot] = watchpoint.control;
    }
    state.bvr = [0; 16];
    state.bcr = [0; 16];
    for (slot, breakpoint) in registers.breakpoints.iter().take(MAX_BREAKPOINTS).enumerate() {
        state.bvr[slot] = breakpoint.value;
        state.bcr[slot] = breakpoint.control;
    }
}

/// Read the hardware single-step control bit without modifying it. Tests only.
#[cfg(all(target_arch = "aarch64", any(test, feature = "test-util")))]
pub(crate) fn single_step_enabled(thread: thread_act_t) -> Result<bool>
{
    let state = read_debug_state(thread)?;
    Ok(state.mdscr_el1 & MDSCR_EL1_SS != 0)
}

#[cfg(any(test, feature = "test-util"))]
/// A port name in the calling process that is not a thread: its own task port. Tests only.
///
/// Every debug-register call on it reaches the kernel and fails in `thread_get_state`
/// with `KERN_INVALID_ARGUMENT`, so a test can check what that failure becomes.
#[doc(hidden)]
#[must_use]
pub fn not_a_thread_port() -> thread_act_t
{
    // SAFETY: reads the task-self port name the runtime set up at startup.
    unsafe { mach2::traps::mach_task_self() }
}

#[cfg(test)]
mod tests
{
    use ferros_core::backend::{HardwareWatchpoint, WatchAccess};
    use ferros_core::types::Address;

    use super::{BreakRegisters, WatchRegisters, encode_breakpoints, encode_watchpoints};

    fn watch(address: u64, len: u8, access: WatchAccess) -> HardwareWatchpoint
    {
        HardwareWatchpoint {
            address: Address::new(address),
            len,
            access,
        }
    }

    #[test]
    fn encodes_block_byte_select_and_access()
    {
        let encoded = encode_watchpoints(
            &[
                watch(0x1000, 8, WatchAccess::Write),
                watch(0x100c, 4, WatchAccess::Read),
                watch(0x2003, 1, WatchAccess::ReadWrite),
            ],
            4,
        )
        .expect("encodable");
        assert_eq!(
            encoded,
            vec![
                // E | PAC=EL0 | LSC=store | BAS=0xff
                WatchRegisters {
                    value: 0x1000,
                    control: 1 | (0b10 << 1) | (0b10 << 3) | (0xff << 5),
                },
                // the high word of the block at 0x1008
                WatchRegisters {
                    value: 0x1008,
                    control: 1 | (0b10 << 1) | (0b01 << 3) | (0xf0 << 5),
                },
                WatchRegisters {
                    value: 0x2000,
                    control: 1 | (0b10 << 1) | (0b11 << 3) | (0x08 << 5),
                },
            ]
        );
    }

    #[test]
    fn rejects_what_the_hardware_cannot_watch()
    {
        let crossing = encode_watchpoints(&[watch(0x1004, 8, WatchAccess::Write)], 4).expect_err("crosses a block");
        assert!(crossing.to_string().contains("8-byte-aligned"), "{crossing}");
        let empty = encode_watchpoints(&[watch(0x1000, 0, WatchAccess::Write)], 4);
        assert!(empty.is_err());
        let full = encode_watchpoints(&[watch(0x1000, 1, WatchAccess::Write); 3], 2).expect_err("over the slots");
        assert!(full.to_string().contains("has 2"), "{full}");
    }

    #[test]
    fn encodes_an_el0_a64_instruction_match()
    {
        let encoded = encode_breakpoints(&[Address::new(0x1_0000_0a00), Address::new(0x1_0000_0a04)], 6).expect("encodable");
        assert_eq!(
            encoded,
            vec![
                // E | PMC=EL0 | BAS=0b1111
                BreakRegisters {
                    value: 0x1_0000_0a00,
                    control: 1 | (0b10 << 1) | (0b1111 << 5),
                },
                BreakRegisters {
                    value: 0x1_0000_0a04,
                    control: 0x1e5,
                },
            ]
        );
    }

    #[test]
    fn rejects_breakpoints_the_hardware_cannot_hold()
    {
        let unaligned = encode_breakpoints(&[Address::new(0x1002)], 6).expect_err("unaligned");
        assert!(unaligned.to_string().contains("4-byte aligned"), "{unaligned}");
        let full = encode_breakpoints(&[Address::new(0x1000), Address::new(0x1004)], 1).expect_err("over the slots");
        assert!(full.to_string().contains("has 1"), "{full}");
        assert!(encode_breakpoints(&[], 0).expect("none").is_empty());
    }

    /// A thread of this process, parked and `thread_suspend`ed; resumed and joined on drop.
    #[cfg(target_arch = "aarch64")]
    struct SuspendedThread
    {
        port: libc::thread_act_t,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    #[cfg(target_arch = "aarch64")]
    impl SuspendedThread
    {
        fn new() -> Self
        {
            use std::os::unix::thread::JoinHandleExt;
            use std::sync::Arc;
            use std::sync::atomic::{AtomicBool, Ordering};

            let stop = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    std::thread::park_timeout(std::time::Duration::from_millis(5));
                }
            });
            // SAFETY: `as_pthread_t` names a live thread until the handle is joined, which
            // only happens in `drop`, after the last use of the port.
            let port = unsafe { libc::pthread_mach_thread_np(handle.as_pthread_t()) };
            // SAFETY: `port` is a thread of this task; the suspend is balanced in `drop`.
            let kr = unsafe { crate::ffi::thread_suspend(port) };
            assert_eq!(kr, mach2::kern_return::KERN_SUCCESS, "thread_suspend");
            Self {
                port,
                stop,
                handle: Some(handle),
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    impl Drop for SuspendedThread
    {
        fn drop(&mut self)
        {
            // Never let the thread run with a step bit set.
            let _ = super::set_single_step(self.port, false);
            // SAFETY: balances the suspend taken in `new`.
            let _ = unsafe { crate::ffi::thread_resume(self.port) };
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                handle.thread().unpark();
                let _ = handle.join();
            }
        }
    }

    /// The thread-state calls `f` makes, as `(gets, sets)`; lower bounds when other tests
    /// in this process make calls at the same time.
    #[cfg(target_arch = "aarch64")]
    fn calls_during(f: impl FnOnce()) -> (u64, u64)
    {
        let (gets, sets) = crate::registers::ipc_counts::snapshot();
        f();
        let (gets_after, sets_after) = crate::registers::ipc_counts::snapshot();
        (gets_after - gets, sets_after - sets)
    }

    /// `set_single_step` sets and clears `MDSCR_EL1.SS`, and writes the debug state on
    /// every call, even when the bit already has the wanted value: skipping that write let
    /// a line step end early (#992), so each call is one get and one set.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn set_single_step_toggles_the_bit_and_always_writes()
    {
        let thread = SuspendedThread::new();
        let port = thread.port;
        assert!(!super::single_step_enabled(port).expect("SS"), "a fresh thread is stepping");

        for (enabled, what) in [
            (false, "clearing a clear bit"),
            (true, "setting the bit"),
            (true, "setting a set bit"),
            (false, "clearing the bit"),
        ] {
            let (gets, sets) = calls_during(|| super::set_single_step(port, enabled).expect(what));
            assert!(gets >= 1, "{what}: no thread_get_state");
            assert!(sets >= 1, "{what}: no thread_set_state");
            assert_eq!(super::single_step_enabled(port).expect("SS"), enabled, "{what}");
        }
    }

    /// A debug state written over another one replaces it: an empty state in between makes
    /// the kernel allocate a new one, which the CPU loads (#1430). A thread without one
    /// needs a single write.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn a_debug_state_is_replaced_and_not_changed_in_place()
    {
        let thread = SuspendedThread::new();
        let port = thread.port;
        let registers = |address| super::DebugRegisters {
            watchpoints: encode_watchpoints(&[watch(address, 8, WatchAccess::Write)], 4).expect("encodable"),
            breakpoints: Vec::new(),
        };
        let watched = || super::read_debug_state(port).expect("debug state").wvr[0];

        super::set_thread_debug(port, &registers(0x1000)).expect("first watchpoint");
        let (_, sets) = calls_during(|| super::set_thread_debug(port, &registers(0x2000)).expect("change it"));
        assert!(sets >= 2, "the watchpoint was changed in place");
        assert_eq!(watched(), 0x2000);
        for enabled in [true, false] {
            let (_, sets) = calls_during(|| super::set_single_step(port, enabled).expect("step bit"));
            assert!(sets >= 2, "the step bit was changed in place");
            assert_eq!(super::single_step_enabled(port).expect("SS"), enabled);
            assert_eq!(watched(), 0x2000, "the step bit write dropped the watchpoint");
        }

        super::set_thread_debug(port, &super::DebugRegisters::default()).expect("clear");
        assert_eq!(
            super::read_debug_state(port).expect("debug state"),
            super::ArmDebugState64::default()
        );
    }

    /// A port that is not a thread fails in `thread_get_state`, the first call.
    #[test]
    fn set_single_step_on_a_non_thread_fails_in_thread_get_state()
    {
        let error = super::set_single_step(super::not_a_thread_port(), true).expect_err("not a thread");
        #[cfg(target_arch = "aarch64")]
        assert!(error.to_string().contains("thread_get_state"), "{error}");
        #[cfg(not(target_arch = "aarch64"))]
        let _ = error;
    }
}
