//! # The macOS runtime: non-local exit entries and the `_sigtramp` signal frame
//!
//! [`MacOSRuntime`] implements [`ferros_core::runtime::TargetRuntime`] for macOS
//! processes.
//!
//! ## Non-local exits
//!
//! Two routes are trapped: the system unwinder resuming at a landing pad, and `_longjmp`.
//!
//! - `libunwind.dylib`: `unw_resume` and the variant `_Unwind_RaiseException` and
//!   `_Unwind_Resume` call on current macOS, `unw_resume_with_frames_walked`. Matched with
//!   every leading underscore removed: the shared cache's symbol table names them
//!   `___unw_resume` (the internal alias), the exports `_unw_resume`.
//! - `libsystem_platform.dylib`: `__longjmp` (the C function `_longjmp`, the leaf that
//!   restores a `jmp_buf`). `longjmp` (raw `_longjmp`) and `siglongjmp` restore the signal
//!   state and branch to it, so trapping it covers all three without stepping through
//!   their system calls.
//!
//! ## Signal handler frames
//!
//! On arm64 Darwin the kernel delivers a signal by building a signal frame on the
//! interrupted thread's stack and starting the thread in `_sigtramp`
//! (`libsystem_platform`, in the dyld shared cache), which calls the handler. xnu's
//! `sendsig` (`bsd/dev/arm/unix_signal.c`) lays the frame out as `struct user_sigframe64`
//! at the new `sp`, 16-byte aligned below the interrupted `sp` and a 128-byte red zone:
//!
//! | offset | size | field |
//! |-------:|-----:|-------|
//! | 0      | 104  | `siginfo_t` |
//! | 104    | 56   | `ucontext_t`; `uc_mcsize` at +40 (816), `uc_mcontext` at +48 |
//! | 160    | 816  | `__darwin_mcontext64`: `__es` (16: far, esr, exception), `__ss` at +16, `__ns` at +288 |
//!
//! `__ss` is the interrupted thread state: `x0`-`x28` at +0, `fp` at +232, `lr` at +240,
//! `sp` at +248, `pc` at +256, `cpsr` at +264. `__ns` is the interrupted
//! `arm_neon_state64_t`, with V0-V31 at +0, 16 bytes each. The kernel passes the handler, `siginfo`
//! and `ucontext` pointers in `x0`, `x3` and `x4`, and leaves every other register,
//! `x29` and `x30` included, as the interrupted code had them. `_sigtramp` (disassembled
//! with `otool -tV`; a frame-record function) runs `stp x22, x21, [sp, #-0x30]!`,
//! `stp x29, x30, [sp, #0x20]`, `add x29, sp, #0x20`, then calls the handler with
//! `blraaz x8`. So in the `_sigtramp` frame the signal frame starts at `fp + 16`, and its
//! frame record holds the interrupted `fp` and the interrupted `x30`. (Offsets checked
//! with `offsetof` against the macOS SDK's `<sys/ucontext.h>` and a handler printing its
//! `ucontext` pointer on this machine: `ucontext - (_sigtramp fp + 16) = 104`,
//! `uc_mcsize = 816`.)
//!
//! The trampoline is recognized by what it leaves in memory rather than by its name, since
//! its image is usually not loaded: a caller frame (arm64 only) with a known frame
//! pointer whose call instruction (`pc - 4`) is an indirect call (`blr`, `blraa`,
//! `blraaz`, `blrab`, `blrabz`), and whose `fp + 16` holds a `ucontext` whose `uc_mcsize`
//! is 816 and whose `uc_mcontext` points just past it. The engine then checks the
//! interrupted `sp` against the end of the signal frame (see
//! the stack unwinder in `ferros_core`).
//!
//! ## System mutexes
//!
//! Rust's standard library on macOS keeps a `Mutex` in a boxed `pthread_mutex_t`.
//! libpthread's 64-bit `struct pthread_mutex_s` (`src/types_internal.h`) is 64 bytes:
//!
//! | offset | size | field |
//! |-------:|-----:|-------|
//! | 0      | 8    | `sig`: `MUTX` or `MUTZ` once initialized, `0x32AAABA?` for a static initializer |
//! | 12     | 4    | `mtxopts`: bit 14 `ulock`, bit 11 `misalign` |
//! | 24     | 24   | `psynch` (`m_tid[2]`, `m_seq[2]`, `m_mis[2]`) or `ulock` (`uval`) |
//! | 48     | 8    | `_reserved[0..2]`: `~address`, to detect a copied mutex |
//!
//! A psynch mutex holds its owner's 64-bit thread id at `m_tid` rounded up to 8 bytes
//! (`MUTEX_GETTID_ADDR`) and its sequence words at `m_seq` rounded up the same way
//! (`MUTEX_GETSEQ_ADDR`). Locking sets the lock bit (`PTH_RWL_EBIT`, 0x2) in the first
//! sequence word (`lgenval`) and then stores the owner's id, and unlocking clears the id
//! before the bit, so the mutex is unlocked only when both are clear. The id is otherwise
//! the owner's, or `PTHREAD_MTX_TID_SWITCHING` (all ones, a handoff to a waiter). A ulock
//! mutex holds 0 in `uval` when unlocked and the owner's thread port name (with a
//! waiters bit) when locked. Checked on this machine: an unlocked mutex reads `mtxopts`
//! `0x20a0` (psynch), `m_tid` 0 and `lgenval` 0; one held by another thread reads that
//! thread's `pthread_threadid_np` id and `lgenval` 2; both hold `~address` at 48.
//!
//! ## References
//!
//! - [xnu `bsd/dev/arm/unix_signal.c`](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/dev/arm/unix_signal.c)
//!   (`sendsig`, `struct user_sigframe64`)
//! - [libpthread `src/types_internal.h`, `src/pthread_mutex.c`](https://github.com/apple-oss-distributions/libpthread)
//!   (`struct pthread_mutex_s`, `MUTEX_GETTID_ADDR`, the ulock owner value)

use std::path::Path;
use std::sync::{Arc, LazyLock};

use ferros_core::arch::Arm64;
use ferros_core::runtime::{ExitSource, LockState, MemoryAccess, SignalContext, TargetRuntime, TrampolineFrame};
use ferros_core::types::{Address, Architecture, Registers, VectorRegisterValue};

/// Functions through which the unwinder transfers control to a landing pad, without
/// their leading underscores.
const RESUME_SYMBOLS: [&str; 2] = ["unw_resume", "unw_resume_with_frames_walked"];

/// The image holding the unwinder's resume functions.
pub const UNWINDER_IMAGE: &str = "libunwind.dylib";
/// The image holding `__longjmp` and `_sigtramp`.
pub const PLATFORM_IMAGE: &str = "libsystem_platform.dylib";

/// The macOS runtime: libunwind, `__longjmp`, `_sigtramp` frames, and `pthread_mutex_t` lock state.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacOSRuntime;

impl MacOSRuntime
{
    /// The runtime as a session holds it.
    #[must_use]
    pub fn shared() -> Arc<dyn TargetRuntime>
    {
        Arc::new(Self)
    }
}

fn is_unwinder_resume(raw: &str) -> bool
{
    RESUME_SYMBOLS.contains(&raw.trim_start_matches('_'))
}

fn is_long_jump(raw: &str) -> bool
{
    raw == "__longjmp"
}

/// Whether `raw` is Rust `std`'s `rust_panic` entry symbol in a Mach-O symbol table.
///
/// `rust_panic` runs after the panic hook (so formatted panic payloads have already been
/// materialized into their `String` buffer) and is reached for both uncaught panics and
/// panics caught by `catch_unwind`.
///
/// Matches both legacy symbol mangling (`_rust_panic`, with Mach-O's leading `_`) and
/// Rust v0 symbol mangling (`__RNvCs<disambiguator>_7___rustc10rust_panic`, or without
/// a disambiguator).
fn is_rust_panic_entry(raw: &str) -> bool
{
    if raw == "_rust_panic" {
        return true;
    }
    let Some(rest) = raw.strip_prefix("__RNvC") else {
        return false;
    };
    let Some(disambiguator) = rest.strip_suffix("7___rustc10rust_panic") else {
        return false;
    };
    if disambiguator.is_empty() {
        return true;
    }
    disambiguator
        .strip_prefix('s')
        .and_then(|s| s.strip_suffix('_'))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_alphanumeric()))
}

static EXIT_SOURCES: LazyLock<[ExitSource; 2]> = LazyLock::new(|| {
    [
        ExitSource::new(UNWINDER_IMAGE, is_unwinder_resume),
        ExitSource::new(PLATFORM_IMAGE, is_long_jump),
    ]
});

impl TargetRuntime for MacOSRuntime
{
    fn exit_sources(&self) -> &[ExitSource]
    {
        &*EXIT_SOURCES
    }

    fn passed_signals(&self) -> &[i32]
    {
        &[libc::SIGCHLD, libc::SIGURG, libc::SIGWINCH]
    }

    fn signal_context(&self, memory: &dyn MemoryAccess, frame: &TrampolineFrame) -> Option<SignalContext>
    {
        if frame.architecture != Architecture::Arm64 {
            return None;
        }
        let fp = frame.fp?;
        // Little-endian: the low half of the word at `pc - 4` is the call instruction.
        let call = memory.read_u64(Address::new(frame.pc.value().checked_sub(4)?)).ok()?;
        #[allow(clippy::cast_possible_truncation, reason = "the low half of the word is the instruction")]
        let instruction = call as u32;
        if !Arm64::is_indirect_call(instruction) {
            return None;
        }
        let start = fp.value().checked_add(16)?;
        let ucontext = start.checked_add(sigframe::UCONTEXT)?;
        let mcontext = start.checked_add(sigframe::MCONTEXT)?;
        let at = |base: u64, offset: u64| -> Option<u64> { memory.read_u64(Address::new(base.checked_add(offset)?)).ok() };
        if at(ucontext, sigframe::UC_MCSIZE)? != sigframe::MCONTEXT_SIZE || at(ucontext, sigframe::UC_MCONTEXT)? != mcontext
        {
            return None;
        }
        let mut general = Vec::with_capacity(29);
        for index in 0..29 {
            general.push(at(mcontext, sigframe::SS_X + 8 * index)?);
        }
        // The rest of the context is worth having without them.
        let vector: Option<Vec<_>> = (0..32)
            .map(|index| {
                let low = at(mcontext, sigframe::NS_V + 16 * index)?;
                let high = at(mcontext, sigframe::NS_V + 16 * index + 8)?;
                Some(VectorRegisterValue::from_u128(u128::from(high) << 64 | u128::from(low)))
            })
            .collect();
        Some(SignalContext {
            general,
            vector: vector.unwrap_or_default(),
            fp: at(mcontext, sigframe::SS_FP)?,
            lr: at(mcontext, sigframe::SS_LR)?,
            sp: at(mcontext, sigframe::SS_SP)?,
            pc: at(mcontext, sigframe::SS_PC)?,
            frame_end: Address::new(mcontext.checked_add(sigframe::MCONTEXT_SIZE)?),
        })
    }

    fn system_mutex_state(&self, address: Address, bytes: &[u8]) -> Option<LockState>
    {
        pthread_mutex::state(address.value(), bytes)
    }

    fn has_panic_entries(&self) -> bool
    {
        true
    }

    fn is_panic_entry(&self, raw: &str) -> bool
    {
        is_rust_panic_entry(raw)
    }

    fn is_dynamic_loader(&self, path: &Path) -> bool
    {
        // The whole path: a user's program may be named `dyld`.
        path == Path::new(crate::images::DEFAULT_DYLD_PATH)
    }

    fn is_image_load_event(&self, registers: &Registers) -> bool
    {
        // `dyld_image_notifier(enum dyld_image_mode mode, uint32_t infoCount, const struct dyld_image_info info[])`
        // passes `mode` in x0 on arm64: `dyld_image_adding == 0`.
        match registers.architecture() {
            Architecture::Arm64 => registers.general.first().is_none_or(|&mode| mode == 0),
            _ => true,
        }
    }
}

/// libpthread's 64-bit `struct pthread_mutex_s` (see
/// [System mutexes](self#system-mutexes)).
mod pthread_mutex
{
    use ferros_core::runtime::LockState;

    /// `sizeof(pthread_mutex_t)`.
    pub(super) const SIZE: usize = 64;
    /// `mtxopts`.
    const OPTIONS: usize = 12;
    /// `psynch.m_tid`, and `ulock.uval` in the same union.
    const TID: usize = 24;
    /// `psynch.m_seq`.
    const SEQ: usize = 32;
    /// `_reserved[0..2]`: `~address`.
    const GUARD: usize = 48;
    /// `mtxopts.options.ulock`.
    pub(super) const OPTION_ULOCK: u32 = 1 << 14;
    /// `PTH_RWL_EBIT` in `lgenval`, the first sequence word: the mutex is held.
    const LOCK_BIT: u32 = 0x2;
    /// `_PTHREAD_MUTEX_SIG_MASK` and `_PTHREAD_MUTEX_SIG_CMP`: `MUTX` or `MUTZ`.
    const SIG_MASK: u32 = 0xffff_fffd;
    /// See [`SIG_MASK`].
    const SIG_CMP: u32 = 0x4d55_5458;
    /// `_PTHREAD_MUTEX_SIG_init_MASK` and `_PTHREAD_MUTEX_SIG_init_CMP`: a static
    /// initializer the first lock has not yet replaced.
    const SIG_INIT_MASK: u32 = 0xffff_fff0;
    /// See [`SIG_INIT_MASK`].
    const SIG_INIT_CMP: u32 = 0x32aa_aba0;

    fn u32_at(bytes: &[u8], offset: usize) -> Option<u32>
    {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
        ))
    }

    fn u64_at(bytes: &[u8], offset: usize) -> Option<u64>
    {
        Some(u64::from_le_bytes(
            bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
        ))
    }

    /// The offset of `field` rounded up to 8 bytes in a mutex at `address`
    /// (`MUTEX_GETTID_ADDR`, `MUTEX_GETSEQ_ADDR`).
    fn aligned(address: u64, field: usize) -> Option<usize>
    {
        let at = address.checked_add(field as u64)?;
        usize::try_from(at.checked_add(7)? / 8 * 8 - address).ok()
    }

    /// Whether the mutex at `address`, whose bytes are `bytes`, is held.
    pub(super) fn state(address: u64, bytes: &[u8]) -> Option<LockState>
    {
        if bytes.len() != SIZE || u32_at(bytes, 4)? != 0 {
            return None;
        }
        let sig = u32_at(bytes, 0)?;
        if sig & SIG_INIT_MASK == SIG_INIT_CMP {
            return Some(LockState::Unlocked);
        }
        // Memory that is not this initialized mutex: another value, or a copy.
        if sig & SIG_MASK != SIG_CMP || u64_at(bytes, GUARD)? != !address {
            return None;
        }
        let unlocked = if u32_at(bytes, OPTIONS)? & OPTION_ULOCK != 0 {
            u32_at(bytes, TID)? == 0
        } else {
            let tid = u64_at(bytes, aligned(address, TID)?)?;
            let lgenval = u32_at(bytes, aligned(address, SEQ)?)?;
            tid == 0 && lgenval & LOCK_BIT == 0
        };
        Some(if unlocked { LockState::Unlocked } else { LockState::Locked })
    }
}

/// Offsets in xnu's arm64 `struct user_sigframe64` (see
/// [Signal handler frames](self#signal-handler-frames)).
pub mod sigframe
{
    /// The `ucontext_t`, after the 104-byte `siginfo_t`.
    pub const UCONTEXT: u64 = 104;
    /// `uc_mcsize` in `ucontext_t`.
    pub const UC_MCSIZE: u64 = 40;
    /// `uc_mcontext` (a pointer) in `ucontext_t`.
    pub const UC_MCONTEXT: u64 = 48;
    /// The `__darwin_mcontext64`, after the 56-byte `ucontext_t`.
    pub const MCONTEXT: u64 = UCONTEXT + 56;
    /// `sizeof(__darwin_mcontext64)`, the kernel's `uc_mcsize` (`UC_FLAVOR_SIZE64`).
    pub const MCONTEXT_SIZE: u64 = 816;
    /// `__ss.__x[0]` in the mcontext, after the 16-byte `__es`.
    pub const SS_X: u64 = 16;
    /// `__ss.__fp`.
    pub const SS_FP: u64 = SS_X + 232;
    /// `__ss.__lr`.
    pub const SS_LR: u64 = SS_X + 240;
    /// `__ss.__sp`.
    pub const SS_SP: u64 = SS_X + 248;
    /// `__ss.__pc`.
    pub const SS_PC: u64 = SS_X + 256;
    /// `__ns.__v[0]`, after the 272-byte `__ss`.
    pub const NS_V: u64 = SS_X + 272;
}

#[cfg(test)]
mod tests
{
    use std::collections::HashMap;

    use ferros_core::error::{DebuggerError, Result};

    use super::*;

    /// Little-endian words at addresses; anything else is unreadable.
    #[derive(Default)]
    struct FakeMemory
    {
        words: HashMap<u64, u64>,
    }

    impl MemoryAccess for FakeMemory
    {
        fn read_u64(&self, address: Address) -> Result<u64>
        {
            self.words
                .get(&address.value())
                .copied()
                .ok_or_else(|| DebuggerError::InvalidArgument(format!("unreadable {address}")))
        }
    }

    /// `blraaz x8`, the call in `_sigtramp`, and `bl` (a direct call).
    const BLRAAZ_X8: u64 = 0xd63f_091f;
    const BL: u64 = 0x9400_0010;
    /// `_sigtramp`'s frame pointer; its signal frame starts 16 bytes above.
    const FP: u64 = 0x1100;
    const MCONTEXT: u64 = FP + 16 + sigframe::MCONTEXT;

    /// A `_sigtramp` frame returning to 0x5000_0044 after `blraaz x8`, its xnu signal
    /// frame at `FP + 16`: interrupted `x0`-`x28` are `0x100 + n`, fp 0x2100, lr
    /// 0x4000_0aa0, sp 0x2000, pc 0x4000_0100 with pointer-authentication bits.
    fn signal_frame() -> FakeMemory
    {
        let mut memory = FakeMemory::default();
        memory.words.insert(0x5000_0040, BLRAAZ_X8);
        let ucontext = FP + 16 + sigframe::UCONTEXT;
        memory.words.insert(ucontext + sigframe::UC_MCSIZE, sigframe::MCONTEXT_SIZE);
        memory.words.insert(ucontext + sigframe::UC_MCONTEXT, MCONTEXT);
        for index in 0..29 {
            memory.words.insert(MCONTEXT + sigframe::SS_X + 8 * index, 0x100 + index);
        }
        memory.words.insert(MCONTEXT + sigframe::SS_FP, 0x2100);
        memory.words.insert(MCONTEXT + sigframe::SS_LR, 0x4000_0aa0);
        memory.words.insert(MCONTEXT + sigframe::SS_SP, 0x2000);
        memory.words.insert(MCONTEXT + sigframe::SS_PC, 0x8012_0000_4000_0100);
        memory
    }

    fn trampoline() -> TrampolineFrame
    {
        TrampolineFrame {
            architecture: Architecture::Arm64,
            pc: Address::new(0x5000_0044),
            sp: Address::new(0x10f0),
            fp: Some(Address::new(FP)),
        }
    }

    #[test]
    fn a_sigtramp_frame_yields_the_saved_thread_state()
    {
        let context = MacOSRuntime
            .signal_context(&signal_frame(), &trampoline())
            .expect("a signal frame");
        assert_eq!(context.general.len(), 29);
        assert_eq!(context.general[0], 0x100);
        assert_eq!(context.general[28], 0x100 + 28);
        assert_eq!(context.fp, 0x2100);
        assert_eq!(context.lr, 0x4000_0aa0);
        assert_eq!(context.sp, 0x2000);
        assert_eq!(context.pc, 0x8012_0000_4000_0100, "the raw pc, stripped by the engine");
        assert_eq!(context.frame_end, Address::new(MCONTEXT + sigframe::MCONTEXT_SIZE));
        assert!(context.vector.is_empty(), "V0-V31 cannot be read here");
    }

    #[test]
    fn a_sigtramp_frame_yields_the_saved_vector_registers()
    {
        // `offsetof` from the SDK: V0-V31, `fpsr`, `fpcr` and padding end the mcontext.
        assert_eq!(sigframe::NS_V + 16 * 32 + 16, sigframe::MCONTEXT_SIZE);
        let mut memory = signal_frame();
        for word in 0..64 {
            memory.words.insert(MCONTEXT + sigframe::NS_V + 8 * word, 0x500 + word);
        }
        let context = MacOSRuntime.signal_context(&memory, &trampoline()).expect("a signal frame");
        assert_eq!(context.vector.len(), 32);
        assert_eq!(context.vector[0].as_u128(), 0x501 << 64 | 0x500);
        assert_eq!(context.vector[31].as_u128(), 0x53f << 64 | 0x53e);
        // One of them missing: none, and the rest of the context as before.
        memory.words.remove(&(MCONTEXT + sigframe::NS_V + 8 * 40));
        let context = MacOSRuntime.signal_context(&memory, &trampoline()).expect("a signal frame");
        assert!(context.vector.is_empty());
        assert_eq!(context.general.len(), 29);
    }

    #[test]
    fn a_frame_without_a_signal_frame_is_not_a_trampoline()
    {
        let none = |memory: &FakeMemory, frame: &TrampolineFrame| MacOSRuntime.signal_context(memory, frame).is_none();
        // A direct call before the return address.
        let mut memory = signal_frame();
        memory.words.insert(0x5000_0040, BL);
        assert!(none(&memory, &trampoline()));
        // A `uc_mcontext` that does not point just past the `ucontext`.
        let mut memory = signal_frame();
        memory
            .words
            .insert(FP + 16 + sigframe::UCONTEXT + sigframe::UC_MCONTEXT, 0x9999);
        assert!(none(&memory, &trampoline()));
        // A wrong `uc_mcsize`.
        let mut memory = signal_frame();
        memory.words.insert(FP + 16 + sigframe::UCONTEXT + sigframe::UC_MCSIZE, 512);
        assert!(none(&memory, &trampoline()));
        // An unreadable register.
        let mut memory = signal_frame();
        memory.words.remove(&(MCONTEXT + sigframe::SS_X + 8 * 7));
        assert!(none(&memory, &trampoline()));
        // An unknown frame pointer, or another architecture.
        let memory = signal_frame();
        assert!(none(
            &memory,
            &TrampolineFrame {
                fp: None,
                ..trampoline()
            }
        ));
        assert!(none(
            &memory,
            &TrampolineFrame {
                architecture: Architecture::X86_64,
                ..trampoline()
            }
        ));
    }

    /// A `pthread_mutex_t` at `address` as a stopped Rust process holds it: `MUTZ`, psynch
    /// options, `tid` in `m_tid` and `lgenval` in `m_seq` (both at offsets rounded up to 8
    /// bytes), and the `~address` guard.
    fn psynch_mutex(address: u64, tid: u64, lgenval: u32) -> Vec<u8>
    {
        let mut bytes = vec![0_u8; pthread_mutex::SIZE];
        bytes[..4].copy_from_slice(b"ZTUM");
        bytes[12..16].copy_from_slice(&0x20a0_u32.to_le_bytes());
        bytes[20..24].copy_from_slice(b"ZTUM");
        let skew = usize::try_from(address.next_multiple_of(8) - address).expect("skew below 8");
        bytes[24 + skew..32 + skew].copy_from_slice(&tid.to_le_bytes());
        bytes[32 + skew..36 + skew].copy_from_slice(&lgenval.to_le_bytes());
        bytes[48..56].copy_from_slice(&(!address).to_le_bytes());
        bytes
    }

    #[test]
    fn pthread_mutex_owner_and_lock_bit_decide_lock_state()
    {
        let runtime = MacOSRuntime;
        let state = |address: u64, bytes: &[u8]| runtime.system_mutex_state(Address::new(address), bytes);
        assert_eq!(state(0x1000, &psynch_mutex(0x1000, 0, 0)), Some(LockState::Unlocked));
        assert_eq!(state(0x1000, &psynch_mutex(0x1000, 0xd1_44ac, 2)), Some(LockState::Locked));
        // A handoff to a waiter.
        assert_eq!(state(0x1000, &psynch_mutex(0x1000, u64::MAX, 2)), Some(LockState::Locked));
        // Locking sets the bit before it stores the owner; unlocking clears the owner first.
        assert_eq!(state(0x1000, &psynch_mutex(0x1000, 0, 2)), Some(LockState::Locked));
        // A misaligned mutex keeps its owner and sequence words at the next 8-byte boundary.
        assert_eq!(state(0x1004, &psynch_mutex(0x1004, 7, 2)), Some(LockState::Locked));
        assert_eq!(state(0x1004, &psynch_mutex(0x1004, 0, 2)), Some(LockState::Locked));
        assert_eq!(state(0x1004, &psynch_mutex(0x1004, 0, 0)), Some(LockState::Unlocked));
        let mut ulock = psynch_mutex(0x1000, 0, 0);
        ulock[12..16].copy_from_slice(&(0x20a0 | pthread_mutex::OPTION_ULOCK).to_le_bytes());
        assert_eq!(state(0x1000, &ulock), Some(LockState::Unlocked));
        ulock[24..28].copy_from_slice(&0x1303_u32.to_le_bytes());
        assert_eq!(state(0x1000, &ulock), Some(LockState::Locked));
        let mut initializer = vec![0_u8; pthread_mutex::SIZE];
        initializer[..4].copy_from_slice(&0x32aa_aba7_u32.to_le_bytes());
        assert_eq!(state(0x1000, &initializer), Some(LockState::Unlocked));
        // A copy elsewhere keeps the original's guard.
        assert_eq!(state(0x2000, &psynch_mutex(0x1000, 0, 0)), None);
        assert_eq!(state(0x1000, &[0; pthread_mutex::SIZE]), None);
        assert_eq!(state(0x1000, &psynch_mutex(0x1000, 0, 0)[..32]), None);
    }

    #[test]
    fn exit_entries_are_the_unwinder_resumes_and_long_jump()
    {
        let sources = MacOSRuntime.exit_sources();
        let unwinder = sources
            .iter()
            .find(|source| source.image() == UNWINDER_IMAGE)
            .expect("libunwind");
        for name in ["_unw_resume", "___unw_resume", "_unw_resume_with_frames_walked"] {
            assert!(unwinder.is_entry(name), "{name}");
        }
        assert!(!unwinder.is_entry("_unw_step"));
        let platform = sources
            .iter()
            .find(|source| source.image() == PLATFORM_IMAGE)
            .expect("platform");
        assert!(platform.is_entry("__longjmp"));
        for name in ["_longjmp", "_siglongjmp", "_longjmperror"] {
            assert!(!platform.is_entry(name), "{name}");
        }
    }

    #[test]
    fn panic_entry_matches_legacy_and_v0_rust_panic()
    {
        let runtime = MacOSRuntime;
        for name in [
            "_rust_panic",
            "__RNvCs2WTG5ncMvhU_7___rustc10rust_panic",
            "__RNvC7___rustc10rust_panic",
        ] {
            assert!(runtime.is_panic_entry(name), "{name}");
        }
        for name in [
            "rust_panic",
            "__rust_start_panic",
            "__RNvCs2WTG5ncMvhU_7___rustc18___rust_start_panic",
            "__RNvCs2WTG5ncMvhU_7___rustc17___rust_drop_panic",
            "__RNvNtCsix6edEI2Fxm_3std9panicking15panic_with_hook",
            "__RNvCs_7___rustc10rust_panic",
        ] {
            assert!(!runtime.is_panic_entry(name), "{name}");
        }
    }

    #[test]
    fn image_load_event_matches_only_dyld_image_adding()
    {
        let runtime = MacOSRuntime;
        let mut regs = Registers::new().with_arch(Architecture::Arm64);
        regs.general = vec![0];
        assert!(runtime.is_image_load_event(&regs), "mode 0 = dyld_image_adding");
        regs.general = vec![1];
        assert!(!runtime.is_image_load_event(&regs), "mode 1 = dyld_image_removing");
        regs.general = vec![2];
        assert!(!runtime.is_image_load_event(&regs), "mode 2 = dyld_image_info_change");
    }
}
