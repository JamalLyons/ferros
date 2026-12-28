//! What a crash reports: the address the program could not access, and whether the thread ran
//! out of stack (issue #1401).

use std::time::Duration;

use ferros_core::{Address, FaultCause, FaultKind, MemoryRegion, StopEvent};
use ferros_tests::harness::{self, Debuggee, TestContext};
use ferros_tests::{Fixture, fixture};

/// Filling an 8 MiB stack takes longer than an ordinary stop.
const CRASH_TIMEOUT: Duration = Duration::from_secs(20);

/// Modes of `soft_faults` and the address each uses.
const ADDRESSES: &[(&str, u64)] = &[("--write-low", 8), ("--null-read", 0), ("--null-store", 0)];

/// Modes of `soft_faults` that use a protected address in or near the stack.
const NEAR_THE_STACK: &[&str] = &["--write-guard", "--write-guard-deep", "--wild-index", "--protected-local"];

/// What a fault stop said.
#[derive(Debug)]
struct Crash
{
    kind: FaultKind,
    address: Option<Address>,
    cause: Option<FaultCause>,
    stack_overflow: bool,
    at: Place,
}

/// Where the thread was.
#[derive(Debug)]
struct Place
{
    /// The address of the code, which must never be mistaken for the bad address.
    pc: Address,
    sp: Address,
}

/// Run `fixture` with `mode` to its crash.
fn crash(t: &TestContext, fixture: &Fixture, mode: &str) -> (Debuggee, Crash)
{
    let mut d = t.launch_with_args(fixture, &[mode]);
    d.resume().expect("resume");
    let stop = d.wait(Some(CRASH_TIMEOUT)).expect("wait for the crash");
    let Some(StopEvent::Fault {
        thread,
        kind,
        address,
        cause,
        stack_overflow,
        ..
    }) = stop
    else {
        panic!("{mode}: expected a fault, got {stop:?}");
    };
    let registers = d.read_registers_for(thread).expect("registers at the crash");
    let crash = Crash {
        kind,
        address,
        cause,
        stack_overflow,
        at: Place {
            pc: registers.pc,
            sp: registers.sp,
        },
    };
    (d, crash)
}

/// The region of `address`, and the one that starts where it ends.
fn regions_at(d: &mut Debuggee, address: Address) -> (MemoryRegion, Option<MemoryRegion>)
{
    let regions = d.memory_regions().expect("memory regions");
    let region = regions
        .iter()
        .find(|region| region.start <= address && address < region.end)
        .unwrap_or_else(|| panic!("{address} is not mapped"))
        .clone();
    let above = regions.into_iter().find(|above| above.start == region.end);
    (region, above)
}

pub(super) fn each_bad_access_names_its_address()
{
    harness::run(|t| {
        let fixture = fixture!("soft_faults");
        for (mode, expected) in ADDRESSES {
            let (_d, crash) = crash(t, &fixture, mode);
            assert_eq!(crash.kind, FaultKind::MemoryAccess, "{mode}: {crash:?}");
            assert_eq!(crash.address, Some(Address::new(*expected)), "{mode}: {crash:?}");
            assert_eq!(crash.cause, Some(FaultCause::Unmapped), "{mode}: {crash:?}");
            assert_ne!(crash.at.pc, Address::new(*expected), "{mode}: {crash:?}");
            assert!(!crash.stack_overflow, "{mode}: {crash:?}");
        }
        // The code's own address, when that is what could not be read.
        let (_d, jump) = crash(t, &fixture, "--jump-null");
        assert_eq!(
            (jump.address, jump.at.pc),
            (Some(Address::new(0)), Address::new(0)),
            "{jump:?}"
        );
        assert!(!jump.stack_overflow, "{jump:?}");

        let (mut d, write) = crash(t, &fixture, "--write-read-only");
        assert_eq!(write.cause, Some(FaultCause::NotPermitted), "{write:?}");
        let address = write.address.expect("the address of the string");
        let (region, _) = regions_at(&mut d, address);
        assert!(region.is_readable() && !region.is_writable(), "{region:?}");
        let text = d.read_memory(address, 9).expect("read the string");
        assert_eq!(text, b"read-only", "{write:?}");
    });
}

/// The address of a misaligned access can be fine: the memory there is readable.
#[test]
fn a_misaligned_access_is_told_from_missing_memory()
{
    harness::run(|t| {
        let (mut d, crash) = crash(t, &fixture!("soft_faults"), "--misaligned");
        assert_eq!(crash.cause, Some(FaultCause::Misaligned), "{crash:?}");
        let address = crash.address.expect("an address");
        assert_eq!(address.value() % 16, 13, "{crash:?}");
        d.read_memory(address, 8).expect("readable memory");
    });
}

#[test]
fn a_fault_that_is_no_memory_access_has_no_address()
{
    harness::run(|t| {
        let (_d, crash) = crash(t, &fixture!("soft_faults"), "--undefined-instruction");
        assert_eq!(crash.kind, FaultKind::IllegalInstruction, "{crash:?}");
        assert_eq!((crash.address, crash.stack_overflow), (None, false), "{crash:?}");
    });
}

/// On the main thread, on a thread the program started, in code whose compiler checks for the
/// end of the stack before it makes a large frame, and at a push, which has not moved the
/// stack pointer when it faults.
#[test]
fn a_stack_overflow_is_recognized_on_every_thread()
{
    harness::run(|t| {
        for mode in ["--overflow", "--overflow-thread"] {
            assert_stack_overflow(t, &fixture!("crashes"), mode);
        }
        for mode in ["--large-frames", "--push-overflow"] {
            assert_stack_overflow(t, &fixture!("soft_faults"), mode);
        }
    });
}

/// `mode` of `fixture` ends in a stack overflow, at an address in the guard area below the
/// stack that the thread's `sp` is in.
fn assert_stack_overflow(t: &TestContext, fixture: &Fixture, mode: &str)
{
    let (mut d, crash) = crash(t, fixture, mode);
    assert_eq!(crash.kind, FaultKind::MemoryAccess, "{mode}: {crash:?}");
    assert!(crash.stack_overflow, "{mode}: {crash:?}");
    let address = crash.address.expect("an address");
    let (guard, stack) = regions_at(&mut d, address);
    let stack = stack.expect("the stack above its guard area");
    assert!(!guard.is_readable() && !guard.is_writable(), "{mode}: {guard:?}");
    assert!(stack.is_writable(), "{mode}: {stack:?}");
    assert_eq!(stack.name.as_deref(), Some("[stack]"), "{mode}: {stack:?}");
    assert!(crash.at.sp < stack.end, "{mode}: another thread's stack: {crash:?} {stack:?}");
}

/// A bad address in or near the stack that has nothing to do with running out of it.
#[test]
fn a_bad_address_near_the_stack_is_no_overflow()
{
    harness::run(|t| {
        for &mode in NEAR_THE_STACK {
            let (mut d, crash) = crash(t, &fixture!("soft_faults"), mode);
            let address = crash.address.expect("an address");
            let (region, _) = regions_at(&mut d, address);
            // The test means something only in a protected part of the stack.
            assert_eq!(region.name.as_deref(), Some("[stack]"), "{mode}: {region:?}");
            assert!(!region.is_writable(), "{mode}: {region:?}");
            assert!(!crash.stack_overflow, "{mode}: {crash:?}");
            if mode == "--write-guard-deep" {
                assert!(crash.at.sp.value() - address.value() < 2048, "{mode}: {crash:?}");
            }
        }
    });
}
