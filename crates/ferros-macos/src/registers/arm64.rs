//! # ARM64 Register Reading and Writing
//!
//! Functions to read and write ARM64 CPU registers from macOS processes using Mach APIs.
//!
//! ## ARM64 Register Layout
//!
//! ARM64 has 31 general-purpose registers (X0-X30) plus special registers:
//!
//! - **X0-X28**: General-purpose registers (29 registers)
//! - **X29 (FP)**: Frame pointer
//! - **X30 (LR)**: Link register (return address)
//! - **SP**: Stack pointer
//! - **PC**: Program counter
//! - **CPSR**: Current Program Status Register (flags)
//!
//! ## Thread State Structure
//!
//! macOS stores ARM64 thread state as an array of 68 `u32` values:
//!
//! ```rs
//! Index 0-28:   X0-X28 (29 registers × 2 u32s = 58 u32s)
//! Index 29:     FP (X29) (2 u32s)
//! Index 30:     LR (X30) (2 u32s)
//! Index 31:     SP (2 u32s)
//! Index 32:     PC (2 u32s)
//! Index 33:     CPSR + format flags or padding (2 u32s)
//! Total: 34 u64s = 68 u32s
//! ```
//!
//! ## References
//!
//! - [ARM64 Register Layout](https://developer.arm.com/documentation/102374/0101/Registers-in-AArch64---general-purpose-registers)
//! - [ARM CPSR Register](https://developer.arm.com/documentation/dui0801/a/A32-and-T32-Instructions/CPSR)
//! - [ARM_THREAD_STATE64 structure](https://opensource.apple.com/source/xnu/xnu-4570.71.2/osfmk/mach/arm/_structs.h)

#[cfg(any(test, feature = "test-util"))]
use std::cell::Cell;

use ferros_core::BackendResult;
use ferros_core::error::{DebuggerError, Result};
use ferros_core::types::{Address, Architecture, Registers, VectorRegisterValue};
use libc::{mach_msg_type_number_t, natural_t, thread_act_t};
#[cfg(target_os = "macos")]
use mach2::kern_return::{KERN_INVALID_ARGUMENT, KERN_SUCCESS};
#[cfg(any(test, feature = "test-util"))]
use mach2::port::MACH_PORT_NULL;
use tracing::debug;

use crate::error::{mach_failure, reword};
use crate::{constants, ffi};

type ArmGprState64 = [natural_t; constants::ARM_THREAD_STATE64_COUNT as usize];

#[cfg(any(test, feature = "test-util"))]
thread_local! {
    static NEON_WRITE_FAULT: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Test hook: fail the next ARM64 NEON write on the calling debugger thread by
/// sending `thread_set_state` to `MACH_PORT_NULL`. With `also_fail_gpr_rollback`, the
/// GPR rollback after it fails the same way. The fault is consumed by the next write.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn fail_next_arm64_neon_write(also_fail_gpr_rollback: bool)
{
    NEON_WRITE_FAULT.set(Some(also_fail_gpr_rollback));
}

/// Read ARM64 registers from a thread
///
/// This function reads the CPU registers from an ARM64 thread using the
/// `thread_get_state()` Mach API with the `ARM_THREAD_STATE64` flavor.
///
/// ## Parameters
///
/// - `thread`: The Mach thread port to read registers from
///
/// ## Returns
///
/// `Ok(Registers)` containing all available register values. NEON state is omitted
/// when Mach reports that the flavor is unavailable.
///
/// ## Registers Read
///
/// - General-purpose registers: X0-X30 (31 registers)
/// - Stack pointer (SP)
/// - Frame pointer (FP/X29)
/// - Program counter (PC)
/// - Current Program Status Register (CPSR)
/// - NEON/SIMD registers: V0-V31 (if available)
/// - Floating-point status registers: FPSR, FPCR (if available)
///
/// ## Mach API: thread_get_state()
///
/// **Flavor**: `ARM_THREAD_STATE64` = 6
/// **Count**: `ARM_THREAD_STATE64_COUNT` = 68 (number of `u32` values)
///
/// ## Errors
///
/// - `DebuggerError::Backend` with the `kern_return_t` of a failed `thread_get_state()`
///   (see `mach_failure`)
///
/// ## See Also
///
/// - [thread_get_state documentation](https://developer.apple.com/documentation/kernel/1418576-thread_get_state/)
pub fn read_registers_arm64(thread: thread_act_t) -> Result<Registers>
{
    let state_words = fetch_arm64_gpr_state(thread)?;

    // macOS stores each 64-bit register as two little-endian words.
    let read_u64 = |idx: usize| -> u64 {
        let low = state_words[idx * 2];
        let high = state_words[idx * 2 + 1];
        (low as u64) | ((high as u64) << 32)
    };

    let mut regs = Registers::new();
    regs.set_architecture(Architecture::Arm64);
    regs.pc = Address::from(read_u64(constants::ARM64_PC_INDEX));
    regs.sp = Address::from(read_u64(constants::ARM64_SP_INDEX));
    regs.fp = Address::from(read_u64(constants::ARM64_FP_INDEX));
    regs.status = state_words[constants::ARM64_CPSR_INDEX] as u64;
    regs.general = (0..=30).map(read_u64).collect();

    if let Some(neon) = fetch_arm64_neon_state(thread)? {
        regs.vector = neon.v.iter().map(|&value| VectorRegisterValue::from_u128(value)).collect();
        regs.floating.fpsr = Some(neon.fpsr);
        regs.floating.fpcr = Some(neon.fpcr);
    }

    Ok(regs)
}

fn fetch_arm64_gpr_state(thread: thread_act_t) -> BackendResult<ArmGprState64>
{
    let mut state = [0; constants::ARM_THREAD_STATE64_COUNT as usize];
    let mut count: mach_msg_type_number_t = constants::ARM_THREAD_STATE64_COUNT;
    super::note_get_state();
    // SAFETY: `state` has length `ARM_THREAD_STATE64_COUNT` (`count` `natural_t` words)
    // and outlives the call; `thread_get_state` validates `thread` and returns a `kern_return_t`.
    let result = unsafe { ffi::thread_get_state(thread, constants::ARM_THREAD_STATE64, state.as_mut_ptr(), &raw mut count) };
    if result != KERN_SUCCESS {
        return Err(mach_failure("thread_get_state(ARM_THREAD_STATE64)", result));
    }
    super::check_state_count("ARM_THREAD_STATE64", constants::ARM_THREAD_STATE64_COUNT, count)?;
    Ok(state)
}

/// Write ARM64 registers to a thread
///
/// Write general-purpose registers and any requested NEON state on a stopped ARM64
/// thread. If Mach rejects the NEON write, restore the original general registers.
///
/// ## Parameters
///
/// - `thread`: The Mach thread port to write registers to
/// - `regs`: The `Registers` structure containing the register values to write
///
/// ## Mach API: thread_set_state()
///
/// **Flavor**: `ARM_THREAD_STATE64` = 6
/// **Count**: `ARM_THREAD_STATE64_COUNT` = 68 (number of `u32` values)
///
/// ## Registers Written
///
/// - General-purpose registers: X0-X30
/// - Stack pointer (SP)
/// - Frame pointer (FP/X29)
/// - Program counter (PC)
/// - Current Program Status Register (CPSR)
/// - NEON/SIMD registers (if available)
/// - Floating-point status registers (FPSR, FPCR)
///
/// ## Errors
///
/// - `DebuggerError::InvalidArgument` if requested NEON state is unavailable.
/// - A categorized Mach error if `thread_get_state()` or `thread_set_state()` fails.
///   A failed rollback adds detail to the original NEON error.
///
/// ## See Also
///
/// - [thread_set_state documentation](https://developer.apple.com/documentation/kernel/1418576-thread_set_state/)
pub fn write_registers_arm64(thread: thread_act_t, regs: &Registers) -> Result<()>
{
    // Consume an armed test fault on every call, so it never outlives this write.
    #[cfg(any(test, feature = "test-util"))]
    let fault = NEON_WRITE_FAULT.take();
    let Some(neon) = prepare_arm64_neon_state(thread, regs)? else {
        return write_arm64_gpr_state(thread, regs);
    };
    // Keep the entire Mach payload, including format flags absent from `Registers`.
    let original = fetch_arm64_gpr_state(thread)?;
    write_arm64_gpr_state(thread, regs)?;

    #[cfg(any(test, feature = "test-util"))]
    let neon_thread = if fault.is_some() { MACH_PORT_NULL } else { thread };
    #[cfg(not(any(test, feature = "test-util")))]
    let neon_thread = thread;
    let Err(error) = set_arm64_neon_state(neon_thread, &neon) else {
        return Ok(());
    };

    #[cfg(any(test, feature = "test-util"))]
    let rollback_thread = if fault == Some(true) { MACH_PORT_NULL } else { thread };
    #[cfg(not(any(test, feature = "test-util")))]
    let rollback_thread = thread;
    let error = match set_arm64_gpr_state(rollback_thread, &original) {
        Ok(()) => error,
        Err(rollback) => reword(error, |message| {
            format!("{message}. Restoring the original general registers of thread {thread} also failed ({rollback})")
        }),
    };
    Err(error.into())
}

pub(crate) fn write_arm64_gpr_state(thread: thread_act_t, regs: &Registers) -> Result<()>
{
    let mut state_words = [0; constants::ARM_THREAD_STATE64_COUNT as usize];

    let mut write_u64 = |idx: usize, value: u64| {
        state_words[idx * 2] = (value & constants::U32_MASK) as natural_t;
        state_words[idx * 2 + 1] = (value >> 32) as natural_t;
    };

    // General-purpose registers X0-X30
    for i in 0..=30 {
        let mut value = regs.general.get(i).copied().unwrap_or(0);
        if i == constants::ARM64_FP_INDEX {
            value = regs.fp.value();
        }
        write_u64(i, value);
    }

    // SP and PC
    write_u64(constants::ARM64_SP_INDEX, regs.sp.value());
    write_u64(constants::ARM64_PC_INDEX, regs.pc.value());

    // Status/CPSR (single u32)
    state_words[constants::ARM64_CPSR_INDEX] = (regs.status & constants::U32_MASK) as natural_t;

    set_arm64_gpr_state(thread, &state_words).map_err(Into::into)
}

fn set_arm64_gpr_state(thread: thread_act_t, state: &ArmGprState64) -> BackendResult<()>
{
    super::note_set_state();
    // SAFETY: `state` points to `ARM_THREAD_STATE64_COUNT` readable `natural_t` words
    // matching the `ARM_THREAD_STATE64` flavor; `thread_set_state` validates `thread`.
    let result = unsafe {
        ffi::thread_set_state(
            thread,
            constants::ARM_THREAD_STATE64,
            state.as_ptr(),
            constants::ARM_THREAD_STATE64_COUNT,
        )
    };

    if result != KERN_SUCCESS {
        return Err(mach_failure("thread_set_state(ARM_THREAD_STATE64)", result));
    }

    Ok(())
}

/// ARM64 NEON/SIMD state structure.
///
/// This structure represents the NEON (Advanced SIMD) register state for ARM64,
/// including 32 128-bit vector registers (V0-V31) and floating-point status/control
/// registers (FPSR, FPCR).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ArmNeonState64
{
    /// Vector registers V0-V31 (32 × 128-bit = 32 × u128)
    v: [u128; 32],
    /// Floating-Point Status Register (FPSR)
    fpsr: u32,
    /// Floating-Point Control Register (FPCR)
    fpcr: u32,
    padding: [u32; 2],
}

const _: () = assert!(size_of::<ArmNeonState64>() == constants::ARM_NEON_STATE64_COUNT as usize * size_of::<natural_t>());

/// Fetch ARM64 NEON/SIMD state from a thread.
///
/// This function reads the NEON vector registers and floating-point status/control
/// registers from an ARM64 thread using the `ARM_NEON_STATE64` flavor.
///
/// ## Parameters
///
/// - `thread`: The Mach thread port to read from
///
/// ## Returns
///
/// `Ok(Some(state))` if NEON state is available and successfully read,
/// `Ok(None)` if NEON state is not available on this system,
/// or an error if `thread_get_state()` failed for other reasons.
///
/// ## Mach API: thread_get_state()
///
/// **Flavor**: `ARM_NEON_STATE64` = 17
/// **Count**: `ARM_NEON_STATE64_COUNT` = 132
///
/// ## Note
///
/// NEON state may not be available on all ARM64 systems. This function gracefully
/// handles the case where NEON is not supported by returning `Ok(None)`.
fn fetch_arm64_neon_state(thread: thread_act_t) -> Result<Option<ArmNeonState64>>
{
    let mut state = ArmNeonState64::default();
    let mut count = constants::ARM_NEON_STATE64_COUNT;
    super::note_get_state();
    // SAFETY: `ArmNeonState64` is `#[repr(C)]` and statically asserted to be
    // `ARM_NEON_STATE64_COUNT` `natural_t` words wide; `state` is writable and outlives the call.
    let kr = unsafe {
        ffi::thread_get_state(
            thread,
            constants::ARM_NEON_STATE64,
            (&raw mut state).cast::<natural_t>(),
            &raw mut count,
        )
    };

    if kr == KERN_SUCCESS {
        super::check_state_count("ARM_NEON_STATE64", constants::ARM_NEON_STATE64_COUNT, count)?;
        Ok(Some(state))
    } else if kr == KERN_INVALID_ARGUMENT {
        debug!("ARM NEON state not available on this system");
        Ok(None)
    } else {
        Err(mach_failure("thread_get_state(ARM_NEON_STATE64)", kr).into())
    }
}

/// Write ARM64 NEON/SIMD state to a thread.
///
/// This function writes NEON vector registers and floating-point status/control
/// registers to an ARM64 thread using the `ARM_NEON_STATE64` flavor.
///
/// ## Parameters
///
/// - `thread`: The Mach thread port to write to
/// - `regs`: The `Registers` structure containing vector and floating-point state
///
/// ## Behavior
///
/// - If no vector registers or floating-point state is set in `regs`, this function
///   returns `Ok(())` without performing any operations.
/// - Only the first 32 vector registers are written (V0-V31).
/// - FPSR and FPCR are written if they are set in `regs.floating`.
///
/// ## Returns
///
/// `Ok(())` if the NEON state was successfully written, or an error if:
/// - NEON state is not available on this system
/// - `thread_set_state()` failed
///
/// ## Errors
///
/// - `DebuggerError::InvalidArgument` if NEON state is unavailable.
/// - A categorized Mach error if `thread_get_state()` or `thread_set_state()` fails.
///
/// ## Mach API: thread_set_state()
///
/// **Flavor**: `ARM_NEON_STATE64` = 17
/// **Count**: `ARM_NEON_STATE64_COUNT` = 132
pub(crate) fn write_arm64_neon_state(thread: thread_act_t, regs: &Registers) -> Result<()>
{
    if let Some(state) = prepare_arm64_neon_state(thread, regs)? {
        set_arm64_neon_state(thread, &state)?;
    }
    Ok(())
}

fn prepare_arm64_neon_state(thread: thread_act_t, regs: &Registers) -> Result<Option<ArmNeonState64>>
{
    if regs.vector.is_empty() && regs.floating.fpsr.is_none() && regs.floating.fpcr.is_none() {
        return Ok(None);
    }

    let mut state = fetch_arm64_neon_state(thread)?
        .ok_or_else(|| DebuggerError::InvalidArgument("ARM NEON state not available on this hardware build".to_string()))?;

    for (idx, value) in regs.vector.iter().take(state.v.len()).enumerate() {
        state.v[idx] = value.as_u128();
    }
    if let Some(fpsr) = regs.floating.fpsr {
        state.fpsr = fpsr;
    }
    if let Some(fpcr) = regs.floating.fpcr {
        state.fpcr = fpcr;
    }
    Ok(Some(state))
}

fn set_arm64_neon_state(thread: thread_act_t, state: &ArmNeonState64) -> BackendResult<()>
{
    super::note_set_state();
    // SAFETY: `ArmNeonState64` is `#[repr(C)]` and statically asserted to be
    // `ARM_NEON_STATE64_COUNT` `natural_t` words wide; `state` is readable for the call.
    let kr = unsafe {
        ffi::thread_set_state(
            thread,
            constants::ARM_NEON_STATE64,
            std::ptr::from_ref(state).cast(),
            constants::ARM_NEON_STATE64_COUNT,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(mach_failure("thread_set_state(ARM_NEON_STATE64)", kr));
    }

    Ok(())
}
