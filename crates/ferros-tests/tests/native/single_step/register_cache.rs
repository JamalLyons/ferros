//! The per-stop register cache and the step-bit short cut (#992).
//!
//! `MacOSBackend` keeps each thread's registers for the rest of a stop, so repeated
//! reads cost no `thread_get_state`; a write, a resume, or a delivered stop drops them.
//! Clearing a single-step bit that is already clear makes no `thread_set_state`.
//! [`diagnostics::thread_state_calls`] counts the calls; each test runs in its own
//! process under nextest, so only this test's debugger moves the counts.

use ferros_core::{BreakpointLocation, ResumeRequest, StopEvent, ThreadId};
use ferros_macos::diagnostics;
use ferros_tests::harness::Debuggee;
use ferros_tests::symbols::function_address;
use ferros_tests::{fixture, harness};

use super::helpers::*;

/// The thread-state calls `f` makes: `(thread_get_state, thread_set_state)`.
fn calls_during<T>(f: impl FnOnce() -> T) -> ((u64, u64), T)
{
    let (gets, sets) = diagnostics::thread_state_calls();
    let value = f();
    let (gets_after, sets_after) = diagnostics::thread_state_calls();
    ((gets_after - gets, sets_after - sets), value)
}

/// `loop_counter` stopped at the entry of `tick`, the trap removed; its thread.
fn stopped_in_tick(d: &mut Debuggee) -> ThreadId
{
    let fixture = fixture!("loop_counter");
    let tick = function_address(d, &fixture, "tick");
    let original = plant_trap(d, tick);
    // Only loop_counter's main thread calls tick, so no peer can reach this trap.
    let (thread, _) = run_to_trap(d, tick);
    backend(d).write_memory(tick, &original).expect("restore the original bytes");
    thread
}

/// Within one stop, the first read of a thread's registers asks the kernel; the rest
/// come from the cache and are the same registers.
#[test]
fn repeated_register_reads_in_one_stop_make_no_thread_state_calls()
{
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &[LONG_LOOP]);
        let thread = stopped_in_tick(&mut d);
        let (first_calls, first) = calls_during(|| backend(&mut d).read_registers(thread).expect("registers"));
        assert!(first_calls.0 > 0, "the first read made no thread_get_state call");
        let (again_calls, again) = calls_during(|| {
            (0..3)
                .map(|_| backend(&mut d).read_registers(thread).expect("registers"))
                .collect::<Vec<_>>()
        });
        assert_eq!(again_calls, (0, 0), "cached reads still called thread_get_state/set_state");
        assert!(
            again.iter().all(|registers| format!("{registers:?}") == format!("{first:?}")),
            "a cached read differs"
        );
    });
}

/// A write, a step, and a continue with an interrupt each drop the cached registers: the
/// next read sees what the thread holds now.
#[test]
fn register_writes_and_resumes_invalidate_the_cache()
{
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &[LONG_LOOP]);
        let thread = stopped_in_tick(&mut d);
        let original = backend(&mut d).read_registers(thread).expect("registers");

        // A write is seen by the next read, and that read asks the kernel again.
        let mut changed = original.clone();
        changed.general[9] = original.general[9] ^ 0x5a5a_5a5a;
        backend(&mut d).write_registers(thread, &changed).expect("write");
        let (calls, read_back) = calls_during(|| backend(&mut d).read_registers(thread).expect("registers"));
        assert!(calls.0 > 0, "the read after a write came from the cache");
        assert_eq!(read_back.general[9], changed.general[9], "the read after a write is stale");
        backend(&mut d).write_registers(thread, &original).expect("restore");
        assert_eq!(
            backend(&mut d).read_registers(thread).expect("registers").general[9],
            original.general[9]
        );

        // A step moves the pc; the read after it must not return the old one.
        let before = pc_of(&mut d, thread);
        assert_eq!(step(&mut d, thread), StopEvent::SingleStep { thread });
        let after = pc_of(&mut d, thread);
        assert_ne!(after, before, "the read after a step returned the pc from before it");
        assert_eq!(
            after,
            backend(&mut d).read_registers(thread).expect("registers").pc,
            "a cached read after the step differs from the first"
        );

        // A continue and an interrupt: the thread ran, so its registers are read again.
        backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
        std::thread::sleep(std::time::Duration::from_millis(50));
        backend(&mut d).interrupt().expect("interrupt");
        assert!(matches!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("wait for the interrupt"),
            Some(StopEvent::Interrupted { .. })
        ));
        let (calls, _) = calls_during(|| backend(&mut d).read_registers(thread).expect("registers"));
        assert!(calls.0 > 0, "the read after a continue came from the cache");
    });
}

/// Clearing a single-step bit that is already clear reads the debug state and writes
/// nothing; setting it writes once, and clearing it then writes once more.
#[test]
fn clearing_a_clear_single_step_bit_makes_no_thread_set_state()
{
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &[LONG_LOOP]);
        let thread = stopped_in_tick(&mut d);
        let port = u32::try_from(thread.raw()).expect("a thread id is a port name");
        assert!(!diagnostics::single_step_enabled(thread).expect("MDSCR_EL1.SS"));

        let (calls, ()) = calls_during(|| ferros_macos::registers::set_single_step(port, false).expect("clear"));
        assert_eq!(calls, (1, 0), "clearing a clear step bit wrote the debug state");

        let (calls, ()) = calls_during(|| ferros_macos::registers::set_single_step(port, true).expect("set"));
        assert_eq!(calls, (1, 1));
        assert!(diagnostics::single_step_enabled(thread).expect("MDSCR_EL1.SS"));
        let (calls, ()) = calls_during(|| ferros_macos::registers::set_single_step(port, true).expect("set again"));
        assert_eq!(calls, (1, 0), "setting a set step bit wrote the debug state");

        let (calls, ()) = calls_during(|| ferros_macos::registers::set_single_step(port, false).expect("clear"));
        assert_eq!(calls, (1, 1));
        assert!(!diagnostics::single_step_enabled(thread).expect("MDSCR_EL1.SS"));
    });
}

/// Thread-state calls per instruction step through `Session::step_instruction` with
/// three register reads per stop (what a front end's stop report does). Prints the
/// per-step counts for the #992 measurement and asserts the cached bound.
#[test]
fn thread_state_calls_per_instruction_step()
{
    const STEPPED: u64 = 50;
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &[LONG_LOOP]);
        let tick = function_address(&mut d, &fixture, "tick");
        d.set_breakpoint(BreakpointLocation::Address(tick)).expect("breakpoint");
        d.resume().expect("resume");
        let thread = match d.wait(Some(STOP_TIMEOUT)).expect("wait") {
            Some(StopEvent::Breakpoint { thread, pc }) if pc == tick => thread,
            other => panic!("expected a breakpoint stop at {tick}, got {other:?}"),
        };
        let ((gets, sets), ()) = calls_during(|| {
            for n in 1..=STEPPED {
                d.step_instruction(thread).expect("step");
                assert_eq!(
                    d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                    Some(StopEvent::SingleStep { thread }),
                    "step {n}"
                );
                for _ in 0..3 {
                    d.read_registers_for(thread).expect("registers");
                }
            }
        });
        eprintln!(
            "#992 measurement: {STEPPED} steps: thread_get_state {gets} ({:.2}/step), thread_set_state {sets} ({:.2}/step)",
            gets as f64 / STEPPED as f64,
            sets as f64 / STEPPED as f64
        );
        // Per step with the cache: arm SS (get + set), the exception loop's pc read for
        // the stop (GPR + NEON), the delivery's check of the step bit the kernel already
        // cleared (get, no set), and one GPR + NEON read that the other reads reuse. Before
        // #992 it was 16 gets and 2 sets. Slack for the first stop's extra reads.
        assert!(gets <= STEPPED * 6 + 4, "{gets} thread_get_state calls for {STEPPED} steps");
        assert!(sets <= STEPPED, "{sets} thread_set_state calls for {STEPPED} steps");
    });
}
