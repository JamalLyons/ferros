//! Hardware execution breakpoints (issue #1088): the CPU's breakpoint registers stop the
//! program, no trap is written into its code, conditions and hit counts work as for traps,
//! a stopped thread steps and continues past one, and asking for more than the hardware
//! has is a typed error.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{Address, BreakpointLocation, DebuggerError, HitCondition, Session, SessionState, StopEvent, ThreadId};
use ferros_macos::diagnostics;
use ferros_tests::arm64::TRAP;
use ferros_tests::harness::{self, Debuggee};
use ferros_tests::symbols::function_address;
use ferros_tests::{fixture, transcript};

/// How long a test waits for one stop after resuming.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The four bytes at `address` in the target as the kernel has them, read through a task
/// port of this test's own: no session overlay can hide a trap there.
fn raw(d: &Debuggee, address: Address) -> Vec<u8>
{
    diagnostics::raw_memory(d.pid(), address, 4).unwrap_or_else(|err| panic!("raw read at {address}: {err}"))
}

/// The next stop within [`STOP_TIMEOUT`]; panics on a timeout.
fn next_stop(session: &mut Session) -> StopEvent
{
    session
        .wait(Some(STOP_TIMEOUT))
        .expect("wait")
        .unwrap_or_else(|| panic!("no stop within {STOP_TIMEOUT:?}"))
}

/// Resume and expect a breakpoint stop at `address`; returns its thread.
fn run_to(session: &mut Session, address: Address) -> ThreadId
{
    session.resume().expect("resume");
    match next_stop(session) {
        StopEvent::Breakpoint { thread, pc } if pc == address => thread,
        other => panic!("expected a breakpoint stop at {address}, got {other:?}"),
    }
}

/// Resume and expect a clean exit.
fn run_to_exit(session: &mut Session)
{
    session.resume().expect("resume");
    match next_stop(session) {
        StopEvent::Exited { code: 0 } => {}
        other => panic!("expected a clean exit, got {other:?}"),
    }
    assert_eq!(session.state(), SessionState::Exited);
}

/// Register `x0` of `thread`: the first argument at a function's entry.
fn x0(session: &mut Session, thread: ThreadId) -> u64
{
    session.read_registers_for(thread).expect("registers").general[0]
}

/// `--hw` at a function's entry stops there on every call, with the instruction bytes
/// unchanged before, while and after it stops; deleted, it stops nothing.
#[test]
fn hardware_breakpoint_stops_without_writing_target_memory()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["3"]);
        let tick = function_address(&mut d, &fixture, "tick");
        let original = raw(&d, tick);
        assert_ne!(original, TRAP, "tick already starts with a trap");

        let id = d
            .set_hardware_breakpoint(BreakpointLocation::Address(tick), None)
            .expect("hardware breakpoint");
        let breakpoint = d.breakpoint(id).expect("listed").clone();
        assert!(breakpoint.hardware && breakpoint.enabled, "{breakpoint:?}");
        assert_eq!(breakpoint.sites.len(), 1);
        assert_eq!(breakpoint.sites[0].address, tick);
        assert_eq!(raw(&d, tick), original, "setting a hardware breakpoint wrote to {tick}");
        assert!(
            d.address_traps().is_empty(),
            "a hardware breakpoint has no trap: {:?}",
            d.address_traps()
        );

        // First call: tick(0). The stop is before the instruction runs.
        let thread = run_to(&mut d, tick);
        assert_eq!(d.breakpoint_hit().map(|hit| hit.id), Some(id));
        assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1);
        assert_eq!(x0(&mut d, thread), 0);
        assert_eq!(raw(&d, tick), original, "stopped at a hardware breakpoint, {tick} changed");

        // Resuming steps over it with the hardware breakpoint cleared and set again: the
        // next call stops too.
        let thread = run_to(&mut d, tick);
        assert_eq!(x0(&mut d, thread), 1);
        assert_eq!(d.breakpoint(id).expect("listed").hit_count, 2);
        assert_eq!(raw(&d, tick), original);

        d.delete_breakpoint(id).expect("delete");
        assert_eq!(d.breakpoints(), []);
        run_to_exit(&mut d);
    });
}

/// A thread stopped at a hardware breakpoint single-steps to the next instruction, and a
/// disabled hardware breakpoint stops nothing until it is enabled again.
#[test]
fn hardware_breakpoint_steps_disables_and_enables()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["4"]);
        let tick = function_address(&mut d, &fixture, "tick");
        let id = d
            .set_hardware_breakpoint(BreakpointLocation::Address(tick), None)
            .expect("hardware breakpoint");

        let thread = run_to(&mut d, tick);
        d.step_instruction(thread).expect("step");
        assert_eq!(next_stop(&mut d), StopEvent::SingleStep { thread });
        assert_eq!(
            d.read_registers_for(thread).expect("registers").pc,
            tick + 4,
            "the step did not execute the instruction at the hardware breakpoint"
        );

        // Disabled across the second call, enabled again for the third: tick(2).
        d.disable_breakpoint(id).expect("disable");
        assert!(!d.breakpoint(id).expect("listed").enabled);
        let marker = fixture.marker_location("loop_sleep");
        let sleep = d.set_breakpoint(marker).expect("software breakpoint at loop_sleep");
        d.resume().expect("resume");
        assert!(
            matches!(next_stop(&mut d), StopEvent::Breakpoint { .. }),
            "expected the first iteration's loop_sleep"
        );
        d.resume().expect("resume");
        assert!(
            matches!(next_stop(&mut d), StopEvent::Breakpoint { .. }),
            "the disabled hardware breakpoint stopped the second call"
        );
        assert_eq!(d.breakpoint_hit().map(|hit| hit.id), Some(sleep));
        d.delete_breakpoint(sleep).expect("delete loop_sleep");
        d.enable_breakpoint(id).expect("enable");
        let thread = run_to(&mut d, tick);
        assert_eq!(x0(&mut d, thread), 2);
        assert_eq!(d.breakpoint(id).expect("listed").hit_count, 2);
        d.delete_breakpoint(id).expect("delete");
        run_to_exit(&mut d);
    });
}

/// A source step over a call stops at a hardware breakpoint inside the callee, as at a
/// trap, and a source step starting on a hardware breakpoint's line moves on past it.
#[test]
fn source_steps_stop_at_and_leave_a_hardware_breakpoint()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args_to_marker(&fixture, &["3"], "loop_call");
        let tick = function_address(&mut d, &fixture, "tick");
        let id = d
            .set_hardware_breakpoint(BreakpointLocation::Address(tick), None)
            .expect("hardware breakpoint");

        // `next` over `counter = tick(counter)` runs into the hardware breakpoint.
        d.step_over().expect("next");
        match next_stop(&mut d) {
            StopEvent::Breakpoint { pc, .. } => assert_eq!(pc, tick),
            other => panic!("expected the hardware breakpoint in tick, got {other:?}"),
        }
        assert_eq!(d.breakpoint_hit().map(|hit| hit.id), Some(id));

        // Stepping out of `tick` from its entry runs past the hardware breakpoint.
        d.step_out().expect("finish");
        assert!(
            matches!(next_stop(&mut d), StopEvent::SingleStep { .. } | StopEvent::Breakpoint { .. }),
            "finish did not stop"
        );
        let pc = d.read_registers().expect("registers").pc;
        assert_ne!(pc, tick, "finish stayed at the hardware breakpoint");
        assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1);
        d.delete_breakpoint(id).expect("delete");
        run_to_exit(&mut d);
    });
}

/// A hardware breakpoint on a source line keeps its hit condition: only the third call of
/// `tick` stops, and every call counts.
#[test]
fn hardware_source_breakpoint_keeps_its_hit_condition()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["5"]);
        let id = d
            .set_hardware_breakpoint(fixture.marker_location("tick_body"), Some(HitCondition::Equal(3)))
            .expect("hardware line breakpoint");
        let site = d.breakpoint(id).expect("listed").sites[0].address;
        let original = raw(&d, site);

        d.resume().expect("resume");
        let StopEvent::Breakpoint { pc, .. } = next_stop(&mut d) else {
            panic!("expected a breakpoint stop");
        };
        assert_eq!(pc, site);
        assert_eq!(d.breakpoint(id).expect("listed").hit_count, 3, "the first two hits stopped");
        assert_eq!(raw(&d, site), original);
        d.delete_breakpoint(id).expect("delete");
        run_to_exit(&mut d);
    });
}

/// Hardware breakpoints at more addresses than the CPU has slots is
/// `DebuggerError::ResourceExhausted`, and the one that did not fit is not added; deleting
/// one frees its slot. Two breakpoints at one address share a slot.
#[test]
fn more_hardware_breakpoints_than_slots_is_a_typed_error()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["3"]);
        let tick = function_address(&mut d, &fixture, "tick");

        let mut set = Vec::new();
        let error = loop {
            let address = tick + 4 * set.len() as u64;
            match d.set_hardware_breakpoint(BreakpointLocation::Address(address), None) {
                Ok(id) => set.push(id),
                Err(error) => break error,
            }
            assert!(set.len() <= 16, "the hardware has at most 16 breakpoints");
        };
        assert!(!set.is_empty(), "arm64 macOS has hardware breakpoints");
        let DebuggerError::ResourceExhausted(message) = &error else {
            panic!("expected ResourceExhausted, got {error:?}");
        };
        assert!(
            message.contains(&format!("the hardware has {} slots", set.len())),
            "{message}"
        );
        assert_eq!(d.breakpoints().len(), set.len(), "the breakpoint that did not fit was added");

        // Sharing an address takes no new slot.
        let shared = d
            .set_hardware_breakpoint(BreakpointLocation::Address(tick), None)
            .expect("a second hardware breakpoint at a used address");
        d.delete_breakpoint(shared).expect("delete shared");

        d.delete_breakpoint(set[0]).expect("delete");
        let address = tick + 4 * set.len() as u64;
        d.set_hardware_breakpoint(BreakpointLocation::Address(address), None)
            .expect("a freed slot takes a new hardware breakpoint");
    });
}

/// `break --hw` in the REPL: the breakpoint is listed as hardware, stops at its function,
/// and JSON mode reports `"hardware": true`.
#[test]
fn repl_break_hw_stops_and_lists_the_breakpoint_as_hardware()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let commands = vec![
            "break --hw tick",
            "breakpoints",
            "continue",
            "continue",
            "delete 1",
            "continue",
        ];
        let run = transcript::launch_batch(&tag, &fixture, &["3"], &commands);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let out = &run.stdout;
        assert!(out.contains("breakpoint 1 at 0x") && out.contains("(hardware)"), "{out}");
        assert!(out.contains("1 tick enabled hits=0 hardware\n"), "{out}");
        assert_eq!(out.matches("stopped: breakpoint 1").count(), 2, "{out}");
        assert!(out.contains("final count: 3"), "{out}");

        let commands = vec!["break --hw tick"];
        let run = transcript::launch_batch_with(&t.tag(), &fixture, &["--json"], &["3"], &commands, None);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let breakpoint = run
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|value| value["type"] == "breakpoint")
            .unwrap_or_else(|| panic!("no breakpoint:\n{}", run.stdout));
        assert_eq!(breakpoint["data"]["hardware"], true, "{}", run.stdout);
    });
}

/// Detaching clears the hardware breakpoints: the released process keeps calling the
/// function they were on (every 10 ms) without trapping, so it keeps running.
#[test]
fn detach_clears_hardware_breakpoints()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let target = t.spawn(&fixture, &["100000"]);
        let mut session = ferros_macos::new_session().expect("session");
        session.attach(target.pid()).expect("attach");
        let tick = function_address(&mut session, &fixture, "tick");
        session
            .set_hardware_breakpoint(BreakpointLocation::Address(tick), None)
            .expect("hardware breakpoint");
        run_to(&mut session, tick);

        session.detach().expect("detach");
        drop(session);
        for _ in 0..6 {
            std::thread::sleep(Duration::from_millis(50));
            let state = harness::process_state(target.pid().raw());
            assert!(
                !state.is_empty() && !state.starts_with('T') && !state.starts_with('Z'),
                "the released process stopped or died at a hardware breakpoint (state {state:?})"
            );
        }
    });
}
