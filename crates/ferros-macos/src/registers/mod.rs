//! # macOS Register Reading
//!
//! Functions to read CPU registers from macOS processes using Mach APIs.
//!
//! On macOS, registers are read using `thread_get_state()` with architecture-specific
//! "flavors" that specify which registers to read:
//!
//! - **ARM64**: `ARM_THREAD_STATE64` (flavor 6)
//!
//! ## Register Layout
//!
//! macOS stores registers as arrays of `natural_t` (which is `u32`). Each 64-bit
//! register is stored as two `u32` values in little-endian format:
//!
//! - Low 32 bits at index `i * 2`
//! - High 32 bits at index `i * 2 + 1`
//!
//! ## References
//!
//! - [thread_get_state documentation](https://developer.apple.com/documentation/kernel/1418576-thread_get_state/)
//! - [ARM64 Register Layout](https://developer.arm.com/documentation/102374/0101/Registers-in-AArch64---general-purpose-registers)
//! - [ARM_THREAD_STATE64 structure](https://opensource.apple.com/source/xnu/xnu-4570.71.2/osfmk/mach/arm/_structs.h)

#[cfg(target_arch = "aarch64")]
pub mod arm64;

pub mod debug;

// Re-export architecture-specific functions
#[cfg(target_arch = "aarch64")]
pub use arm64::{read_registers_arm64, write_registers_arm64};
// Re-export debug register functions
pub use debug::set_single_step;
#[cfg(all(target_arch = "aarch64", any(test, feature = "test-util")))]
pub(crate) use debug::single_step_enabled;
pub(crate) use debug::{
    DebugRegisters, encode_breakpoints, encode_watchpoints, hardware_breakpoint_slots, hardware_watchpoint_slots,
    set_task_debug, set_thread_debug,
};

/// Process-wide counts of the `thread_get_state` and `thread_set_state` calls this module
/// makes, so tests can show how many IPCs a stop costs. Tests only.
#[cfg(any(test, feature = "test-util"))]
pub(crate) mod ipc_counts
{
    use std::sync::atomic::{AtomicU64, Ordering};

    static GETS: AtomicU64 = AtomicU64::new(0);
    static SETS: AtomicU64 = AtomicU64::new(0);

    /// One `thread_get_state` call.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn note_get()
    {
        GETS.fetch_add(1, Ordering::Relaxed);
    }

    /// One `thread_set_state` call.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn note_set()
    {
        SETS.fetch_add(1, Ordering::Relaxed);
    }

    /// `(thread_get_state, thread_set_state)` calls so far.
    pub(crate) fn snapshot() -> (u64, u64)
    {
        (GETS.load(Ordering::Relaxed), SETS.load(Ordering::Relaxed))
    }
}

/// Count one `thread_get_state` call (a no-op outside tests). Arm64 only: the register
/// state calls exist only there.
#[cfg(target_arch = "aarch64")]
#[inline]
pub(crate) fn note_get_state()
{
    #[cfg(any(test, feature = "test-util"))]
    ipc_counts::note_get();
}

/// Count one `thread_set_state` call (a no-op outside tests). Arm64 only, as above.
#[cfg(target_arch = "aarch64")]
#[inline]
pub(crate) fn note_set_state()
{
    #[cfg(any(test, feature = "test-util"))]
    ipc_counts::note_set();
}

/// Reject a short read from `thread_get_state`.
#[cfg(target_arch = "aarch64")]
pub(super) fn check_state_count(
    flavor: &str,
    expected: libc::mach_msg_type_number_t,
    actual: libc::mach_msg_type_number_t,
) -> ferros_core::BackendResult<()>
{
    if actual < expected {
        return Err(ferros_core::BackendError::Os {
            code: -1,
            message: format!("thread_get_state({flavor}) returned short count: expected {expected}, got {actual}"),
        });
    }
    Ok(())
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests
{
    use super::check_state_count;

    #[test]
    fn check_state_count_rejects_short_read()
    {
        let err = check_state_count("ARM_THREAD_STATE64", 68, 32).expect_err("short count must fail");
        let msg = err.to_string();
        assert!(msg.contains("ARM_THREAD_STATE64"), "unexpected message: {msg}");
        assert!(msg.contains("68"), "unexpected message: {msg}");
        assert!(msg.contains("32"), "unexpected message: {msg}");
    }

    #[test]
    fn check_state_count_accepts_full_or_larger_read()
    {
        check_state_count("ARM_THREAD_STATE64", 68, 68).expect("exact count must succeed");
        check_state_count("ARM_THREAD_STATE64", 68, 70).expect("larger count must succeed");
    }

    /// The counters only grow, and each note moves its own one. Other tests in the same
    /// process may add calls, so the checks are lower bounds.
    #[test]
    fn thread_state_notes_count_gets_and_sets_separately()
    {
        let (gets, sets) = super::ipc_counts::snapshot();
        super::note_get_state();
        super::note_get_state();
        let (gets_after, sets_mid) = super::ipc_counts::snapshot();
        assert!(gets_after >= gets + 2, "two gets moved the count {gets} to {gets_after}");
        assert!(sets_mid >= sets);
        super::note_set_state();
        let (gets_end, sets_after) = super::ipc_counts::snapshot();
        assert!(sets_after > sets_mid, "a set did not move the count {sets_mid}");
        assert!(gets_end >= gets_after);
    }

    #[test]
    fn ipc_counts_note_get_and_note_set_feed_snapshot()
    {
        let before = super::ipc_counts::snapshot();
        super::ipc_counts::note_get();
        super::ipc_counts::note_set();
        let after = super::ipc_counts::snapshot();
        assert!(after.0 > before.0 && after.1 > before.1, "{before:?} -> {after:?}");
    }
}
