//! # macOS Debug Register Manipulation
//!
//! Functions to read and write CPU debug registers for hardware single-step
//! ([`set_single_step`]).
//!
//! ## Flavors
//!
//! - **ARM64**: `ARM_DEBUG_STATE64` (flavor 15) - `MDSCR_EL1.SS`
//!
//! ## See Also
#![cfg_attr(target_arch = "aarch64", doc = "- [`super::arm64`] for general-purpose ARM64 registers")]

#[cfg(not(target_arch = "aarch64"))]
use ferros_core::error::DebuggerError;
use ferros_core::error::Result;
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
#[derive(Debug, Default, Clone, Copy)]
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

/// Set (`enabled`) or clear the hardware single-step bit of `thread`.
///
/// On arm64 this reads `ARM_DEBUG_STATE64` (flavor 15) with `thread_get_state`, sets or
/// clears `MDSCR_EL1.SS` (bit 0) and writes the state back with `thread_set_state`,
/// keeping the rest of the debug state unchanged. XNU also sets or clears
/// `PSTATE.SS` in the thread's saved user state, so once the thread next returns to
/// user mode it executes exactly one instruction and then takes a software-step
/// exception. The kernel (`handle_sw_step_debug` in `osfmk/arm64/sleh.c`) clears the bit
/// again before it raises `EXC_BREAKPOINT` with codes `[EXC_ARM_BREAKPOINT, 0]`, which
/// the exception loop reports as `StopEvent::SingleStep`.
///
/// The thread must be stopped (suspended, or the whole task suspended). Clearing a bit
/// that is already clear is harmless.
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
        // SAFETY: `state` is a correctly sized, writable `ARM_DEBUG_STATE64` buffer of
        // `count` natural_t words that outlives both calls; `thread` is a thread send
        // right the caller holds.
        unsafe {
            let mut state = ArmDebugState64::default();
            let mut count = constants::ARM_DEBUG_STATE64_COUNT;
            let kr = ffi::thread_get_state(
                thread,
                constants::ARM_DEBUG_STATE64,
                (&raw mut state).cast::<natural_t>(),
                &raw mut count,
            );
            if kr != KERN_SUCCESS {
                return Err(mach_failure("thread_get_state", kr).into());
            }
            super::check_state_count("ARM_DEBUG_STATE64", constants::ARM_DEBUG_STATE64_COUNT, count)?;

            if enabled {
                state.mdscr_el1 |= MDSCR_EL1_SS;
            } else {
                state.mdscr_el1 &= !MDSCR_EL1_SS;
            }

            let kr = ffi::thread_set_state(
                thread,
                constants::ARM_DEBUG_STATE64,
                (&raw const state).cast::<natural_t>(),
                constants::ARM_DEBUG_STATE64_COUNT,
            );
            if kr != KERN_SUCCESS {
                return Err(mach_failure("thread_set_state", kr).into());
            }
        }
        Ok(())
    }
}

/// Read the hardware single-step control bit without modifying it. Tests only.
#[cfg(all(target_arch = "aarch64", any(test, feature = "test-util")))]
pub(crate) fn single_step_enabled(thread: thread_act_t) -> Result<bool>
{
    let mut state = ArmDebugState64::default();
    let mut count = constants::ARM_DEBUG_STATE64_COUNT;
    // SAFETY: the buffer has the ARM_DEBUG_STATE64 layout and `count` words.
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
