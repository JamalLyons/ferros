//! Mapping a Mach exception to a portable stop event.

use super::*;

/// Get the thread state flavor for the given architecture.
///
/// Returns the appropriate thread state flavor constant for use with
/// `thread_get_state()` and `thread_set_state()`.
///
/// ## Thread State Flavors
///
/// - **ARM64**: Returns `6` (`ARM_THREAD_STATE64`)
/// - **x86-64**: Returns `4` (`x86_THREAD_STATE64`)
///
/// See: [thread_get_state(3) man page](https://developer.apple.com/documentation/kernel/1418576-thread_get_state/)
pub(crate) fn thread_state_flavor_for_arch(architecture: Architecture) -> c_int
{
    match architecture {
        Architecture::Arm64 => 6,
        Architecture::X86_64 => 4,
        Architecture::Unknown(_) => 6,
    }
}

/// Convert a Mach exception to a [`StopEvent`].
///
/// Maps Mach exception types to portable stop events.
///
/// ## Exception Types
///
/// - `EXC_BREAKPOINT` with codes `[EXC_ARM_BREAKPOINT, 0]` -> `StopEvent::SingleStep`:
///   XNU's `handle_sw_step_debug` (`osfmk/arm64/sleh.c`) raises exactly these codes when
///   a hardware single-step completes. (On x86-64, `EXC_I386_SGL` is also 1.)
/// - `EXC_BREAKPOINT` with codes `[EXC_ARM_DA_DEBUG, address]` -> `StopEvent::Watchpoint`:
///   XNU's `handle_watchpoint` (`osfmk/arm64/sleh.c`) raises these for a hardware
///   watchpoint, with the faulting data address. The access has not happened yet.
/// - any other `EXC_BREAKPOINT` -> `StopEvent::Breakpoint` with the raw `pc` (not rewound;
///   on arm64 it already points at the `brk`, whose codes are `[EXC_ARM_BREAKPOINT, pc]`,
///   and the engine maps it with `Arch::pc_after_trap`)
/// - `EXC_BAD_ACCESS` -> `StopEvent::Fault(MemoryAccess)`, with the address the hardware
///   reported ([`accessed_address`]); [`fault_is_stack_overflow`] says whether it is a
///   stack overflow, and is asked only about a fault with an address
/// - `EXC_BAD_INSTRUCTION` -> `StopEvent::Fault(IllegalInstruction)`
/// - `EXC_ARITHMETIC` -> `StopEvent::Fault(Arithmetic)`
///
///   These are synchronous faults, not held Unix signals: XNU keeps no soft-signal
///   decision for them, so a resume has no signal to deliver and the thread retries
///   the faulting instruction.
/// - `EXC_SOFTWARE/EXC_SOFT_SIGNAL` -> `StopEvent::Signal`, the held Unix signal
/// - any other `EXC_SOFTWARE` -> `StopEvent::Other`, which holds no signal. XNU raises
///   `EXC_SOFTWARE` itself only with `EXC_SOFT_SIGNAL`, but any holder of a send right
///   to the task's exception port can raise one with other codes (the
///   `EXC_UNIX_*` codes of `<mach/exception_types.h>`, or its own), and nothing is
///   held for such a stop: reporting it as a signal made a forwarding resume fail.
/// - anything else (or a breakpoint whose pc cannot be read) -> `StopEvent::Other`
///
/// See: [Mach Exception Types](https://developer.apple.com/documentation/kernel/1402149-exception_types/)
pub(crate) fn stop_event_from_exception(
    exception: exception_type_t,
    thread: ThreadId,
    pc: Option<u64>,
    codes: [i64; 2],
    fault_is_stack_overflow: impl FnOnce(u64) -> bool,
) -> StopEvent
{
    let signal = |signal| StopEvent::Signal { thread, signal };
    let fault = |kind, name: &str| StopEvent::Fault {
        thread,
        kind,
        detail: format!("{name}, codes {codes:?}"),
        address: None,
        cause: None,
        stack_overflow: false,
    };
    match exception as u32 {
        EXC_BREAKPOINT if codes == [EXC_ARM_BREAKPOINT, 0] => StopEvent::SingleStep { thread },
        EXC_BREAKPOINT if codes[0] == EXC_ARM_DA_DEBUG => StopEvent::Watchpoint {
            thread,
            address: Address::from(codes[1] as u64),
        },
        EXC_BREAKPOINT => match pc {
            Some(pc) => StopEvent::Breakpoint {
                thread,
                pc: Address::from(pc),
            },
            None => StopEvent::Other {
                thread: Some(thread),
                reason: format!("EXC_BREAKPOINT (pc unreadable), codes {codes:?}"),
            },
        },
        EXC_BAD_ACCESS => {
            let address = accessed_address(codes);
            StopEvent::Fault {
                thread,
                kind: FaultKind::MemoryAccess,
                detail: format!("EXC_BAD_ACCESS, codes {codes:?}"),
                address: address.map(Address::from),
                cause: access_cause(codes[0]),
                stack_overflow: address.is_some_and(fault_is_stack_overflow),
            }
        }
        EXC_BAD_INSTRUCTION => fault(FaultKind::IllegalInstruction, "EXC_BAD_INSTRUCTION"),
        EXC_ARITHMETIC => fault(FaultKind::Arithmetic, "EXC_ARITHMETIC"),
        // XNU stores the signal number, a C `int`, in the 64-bit code; narrowing reads it back.
        #[allow(clippy::cast_possible_truncation, reason = "the code holds a C int signal number")]
        EXC_SOFTWARE if codes[0] == EXC_SOFT_SIGNAL => signal(codes[1] as c_int),
        // Not a held Unix signal: XNU keeps a soft-signal decision only for
        // `EXC_SOFT_SIGNAL`, so a `Signal` here would be one a forwarding resume is
        // refused for (`check_resume_request`).
        EXC_SOFTWARE => StopEvent::Other {
            thread: Some(thread),
            reason: format!("EXC_SOFTWARE, codes {codes:?}"),
        },
        other => StopEvent::Other {
            thread: Some(thread),
            reason: format!("Mach exception {other}, codes {codes:?}"),
        },
    }
}

/// The address an `EXC_BAD_ACCESS` with `codes` could not access.
///
/// XNU's `handle_user_abort` (`osfmk/arm64/sleh.c`) raises `[kern_return_t, address]` for
/// memory that is unmapped (`KERN_INVALID_ADDRESS`) or protected
/// (`KERN_PROTECTION_FAILURE`), and `[EXC_ARM_DA_ALIGN, address]` for an unaligned access.
/// The second code of the other arm64 kinds, all above `EXC_ARM_DA_ALIGN` (a misaligned `sp`,
/// a failed pointer authentication), is not an address the program asked for.
fn accessed_address(codes: [i64; 2]) -> Option<u64>
{
    /// Below every `EXC_ARM_*` code: a `kern_return_t`.
    const FIRST_ARM_CODE: i64 = 0x100;
    let [code, address] = codes;
    ((1..FIRST_ARM_CODE).contains(&code) || code == EXC_ARM_DA_ALIGN).then(|| address.cast_unsigned())
}

/// `EXC_ARM_DA_ALIGN` from `<mach/arm/exception.h>`.
const EXC_ARM_DA_ALIGN: i64 = 0x101;

/// What the first code of an `EXC_BAD_ACCESS` says about the access. `None` for a code that
/// says something else, such as `KERN_MEMORY_ERROR` for a file that got shorter.
fn access_cause(code: i64) -> Option<FaultCause>
{
    const INVALID_ADDRESS: i64 = libc::KERN_INVALID_ADDRESS as i64;
    const PROTECTION_FAILURE: i64 = libc::KERN_PROTECTION_FAILURE as i64;
    match code {
        INVALID_ADDRESS => Some(FaultCause::Unmapped),
        PROTECTION_FAILURE => Some(FaultCause::NotPermitted),
        EXC_ARM_DA_ALIGN => Some(FaultCause::Misaligned),
        _ => None,
    }
}

/// Unix signal exception code from `<mach/exception_types.h>`.
pub(crate) const EXC_SOFT_SIGNAL: i64 = 0x10003;

/// `EXC_ARM_BREAKPOINT` from `<mach/arm/exception.h>`: the code of every arm64
/// `EXC_BREAKPOINT` (a `brk`, a hardware breakpoint, or a completed single-step).
pub(crate) const EXC_ARM_BREAKPOINT: i64 = 1;

/// `EXC_ARM_DA_DEBUG` from `<mach/arm/exception.h>`: a hardware watchpoint's
/// `EXC_BREAKPOINT` code; the second code is the data address.
pub(crate) const EXC_ARM_DA_DEBUG: i64 = 0x102;

#[cfg(test)]
mod tests
{
    use super::*;

    const THREAD: u64 = 0x1403;

    fn event(exception: u32, pc: Option<u64>, codes: [i64; 2]) -> StopEvent
    {
        stop_event_from_exception(exception as exception_type_t, ThreadId::from(THREAD), pc, codes, |_| false)
    }

    /// The fault of an `EXC_BAD_ACCESS`: its address and whether it is a stack overflow,
    /// when `overflow` says so of every address.
    fn bad_access(codes: [i64; 2], overflow: bool) -> (Option<u64>, bool)
    {
        let thread = ThreadId::from(THREAD);
        match stop_event_from_exception(EXC_BAD_ACCESS as exception_type_t, thread, None, codes, |_| overflow) {
            StopEvent::Fault {
                address, stack_overflow, ..
            } => (address.map(|address| address.value()), stack_overflow),
            other => panic!("not a fault: {other:?}"),
        }
    }

    #[test]
    fn the_first_code_says_what_was_wrong_with_the_access()
    {
        const CAUSES: &[(i64, Option<FaultCause>)] = &[
            (1, Some(FaultCause::Unmapped)),
            (2, Some(FaultCause::NotPermitted)),
            (0x101, Some(FaultCause::Misaligned)),
            // KERN_MEMORY_ERROR and EXC_ARM_PAC_FAIL.
            (10, None),
            (0x105, None),
        ];
        for (code, expected) in CAUSES {
            let StopEvent::Fault { cause, .. } = event(EXC_BAD_ACCESS, None, [*code, 0x1001]) else {
                panic!("not a fault");
            };
            assert_eq!(cause, *expected, "{code:#x}");
        }
    }

    #[test]
    fn a_bad_access_carries_the_address_the_hardware_reported()
    {
        const REPORTED: &[([i64; 2], Option<u64>)] = &[
            // KERN_INVALID_ADDRESS and KERN_PROTECTION_FAILURE; address 0 is an address.
            ([1, 8], Some(8)),
            ([1, 0], Some(0)),
            ([2, 0x1_0000_4000], Some(0x1_0000_4000)),
            // The code is signed, the address is not.
            ([1, i64::MIN + 0x1234], Some(0x8000_0000_0000_1234)),
            // EXC_ARM_DA_ALIGN, then EXC_ARM_SP_ALIGN and EXC_ARM_PAC_FAIL.
            ([0x101, 0x1001], Some(0x1001)),
            ([0x103, 0x1001], None),
            ([0x105, 0x1001], None),
        ];
        for (codes, address) in REPORTED {
            assert_eq!(bad_access(*codes, false), (*address, false), "{codes:x?}");
            // Without an address there is nothing to compare with the stack.
            assert_eq!(bad_access(*codes, true), (*address, address.is_some()), "{codes:x?}");
        }
    }

    #[test]
    fn completed_single_step_is_a_single_step_stop()
    {
        // What `handle_sw_step_debug` raises; the pc is irrelevant.
        assert_eq!(
            event(EXC_BREAKPOINT, Some(0x1_0000_0aac), [EXC_ARM_BREAKPOINT, 0]),
            StopEvent::SingleStep {
                thread: ThreadId::from(THREAD)
            }
        );
        assert_eq!(
            event(EXC_BREAKPOINT, None, [EXC_ARM_BREAKPOINT, 0]),
            StopEvent::SingleStep {
                thread: ThreadId::from(THREAD)
            }
        );
    }

    #[test]
    fn brk_is_a_breakpoint_stop_at_the_raw_pc()
    {
        // A `brk` carries its own address as the second code.
        assert_eq!(
            event(EXC_BREAKPOINT, Some(0x1_0000_0aa8), [EXC_ARM_BREAKPOINT, 0x1_0000_0aa8]),
            StopEvent::Breakpoint {
                thread: ThreadId::from(THREAD),
                pc: Address::from(0x1_0000_0aa8),
            }
        );
        // Any other breakpoint code is a breakpoint too, never a step.
        assert!(matches!(
            event(EXC_BREAKPOINT, Some(0x40), [2, 0]),
            StopEvent::Breakpoint { .. }
        ));
        assert!(matches!(
            event(EXC_BREAKPOINT, None, [EXC_ARM_BREAKPOINT, 0x40]),
            StopEvent::Other { .. }
        ));
    }

    #[test]
    fn watchpoint_is_a_watchpoint_stop_at_the_data_address()
    {
        assert_eq!(
            event(EXC_BREAKPOINT, Some(0x1_0000_0aa8), [EXC_ARM_DA_DEBUG, 0x0001_6fdf_f008]),
            StopEvent::Watchpoint {
                thread: ThreadId::from(THREAD),
                address: Address::from(0x0001_6fdf_f008),
            }
        );
    }

    #[test]
    fn other_exceptions_keep_their_mapping()
    {
        let thread = ThreadId::from(THREAD);
        for (exception, kind) in [
            (EXC_BAD_ACCESS, FaultKind::MemoryAccess),
            (EXC_BAD_INSTRUCTION, FaultKind::IllegalInstruction),
            (EXC_ARITHMETIC, FaultKind::Arithmetic),
        ] {
            let stop = event(exception, None, [1, 0]);
            assert!(
                matches!(stop, StopEvent::Fault { thread: t, kind: k, .. } if t == thread && k == kind),
                "exception {exception}: {stop:?}"
            );
            assert_eq!(stop.deliverable_signal(), None);
        }
        assert_eq!(
            event(EXC_SOFTWARE, None, [EXC_SOFT_SIGNAL, i64::from(libc::SIGUSR1)]),
            StopEvent::Signal {
                thread,
                signal: libc::SIGUSR1
            }
        );
    }

    #[test]
    fn software_exception_other_than_a_soft_signal_holds_no_signal()
    {
        // Issue #244: these used to decode as `Signal(SIGTRAP)`, which no soft-signal
        // exception backs, so a forwarding continue was refused.
        let thread = ThreadId::from(THREAD);
        // `EXC_UNIX_BAD_SYSCALL`, `EXC_UNIX_BAD_PIPE`, `EXC_UNIX_ABORT`, and a code of no
        // known meaning.
        for code in [0x10000, 0x10001, 0x10002, 7] {
            let stop = event(EXC_SOFTWARE, None, [code, 0]);
            assert!(
                matches!(&stop, StopEvent::Other { thread: Some(t), reason } if *t == thread && reason.contains("EXC_SOFTWARE")),
                "code {code:#x}: {stop:?}"
            );
            assert_eq!(stop.deliverable_signal(), None, "code {code:#x}");
        }
    }
}
