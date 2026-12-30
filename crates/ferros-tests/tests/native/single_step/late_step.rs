//! The completion of an instruction step that is published only with the next command,
//! because an interrupt ended the step first (issue #1514).
//!
//! The kernel raises the completion as the interrupt stops the program, and the exception
//! thread can take long to publish it. The publication pause forces that order with a real
//! completion: behind the interrupt, between the next command's drain and its resume, or
//! once that command runs. Each case has a process of its own.

use std::time::Duration;

use ferros_core::{Address, BreakpointLocation, Session, StopEvent, ThreadId};
use ferros_macos::exception::ReplyFaultInjector;
use ferros_macos::{MacOSBackend, diagnostics};
use ferros_tests::arm64::{Flow, flow};
use ferros_tests::{fixture, harness};

use super::helpers::*;
use super::late_trap::{Release, first_of_two_calls, interrupt, run_to, wait_until};

/// When the completion of the interrupted step is published.
#[derive(Debug, Clone, Copy)]
enum Arrival
{
    /// Before the next command.
    Queued,
    /// After the next command drained the queue, so its resume is refused.
    Refused,
    /// Once the next command runs.
    Running,
}

/// Every command that lets the program run.
const COMMANDS: &[&str] = &["continue", "run to a location", "next", "step", "stepi"];

const ARRIVALS: [Arrival; 3] = [Arrival::Queued, Arrival::Refused, Arrival::Running];

/// Start `step`, one instruction of `thread`, and interrupt it before its completion is
/// published. Returns the pc after that instruction.
pub(super) fn interrupt_a_step(
    d: &mut Session,
    faults: &ReplyFaultInjector,
    thread: ThreadId,
    step: impl FnOnce(&mut Session) -> ferros_core::error::Result<()>,
) -> Address
{
    let before = d.read_registers_for(thread).expect("registers").pc;
    faults.pause_next_stop_publication();
    step(d).expect("start a step");
    wait_until("the step never completed", || faults.stop_publication_is_paused());
    interrupt(d);
    let after = d.read_registers_for(thread).expect("registers").pc;
    assert_ne!(after, before, "the step ran its instruction");
    after
}

/// Start `command` with the completion published as `arrival` says.
fn start_with_a_late_completion(
    d: &mut Session,
    faults: &ReplyFaultInjector,
    arrival: Arrival,
    command: impl FnOnce(&mut Session) -> ferros_core::error::Result<()>,
)
{
    let published = || wait_until("the completion was never published", || faults.has_pending_stop());
    match arrival {
        Arrival::Queued => {
            faults.release_stop_publication();
            published();
        }
        Arrival::Refused => faults.publish_paused_stop_during_next_resume(),
        Arrival::Running => {}
    }
    command(d).expect("start the next command");
    if matches!(arrival, Arrival::Running) {
        faults.release_stop_publication();
        published();
    }
}

/// The step bit is off and no stop is left for a stopped `thread`.
fn assert_settled(d: &mut Session, thread: ThreadId, case: &str)
{
    assert!(!diagnostics::single_step_enabled(thread).expect("MDSCR_EL1.SS"), "{case}");
    assert_eq!(d.wait(Some(Duration::ZERO)).expect("drained"), None, "{case}");
}

/// The instruction after the one at `pc`.
fn successor(d: &mut Session, pc: Address) -> Address
{
    let bytes = d.read_memory(pc, 4).expect("the instruction");
    match flow(pc.value(), u32::from_le_bytes(bytes.try_into().expect("four bytes"))) {
        Flow::Next => pc + 4,
        Flow::Direct(target) => Address::new(target),
        other => panic!("the instruction at {pc} needs a fixed successor, got {other:?}"),
    }
}

/// `source`: the interrupted step is one of `next`'s, not the user's own.
fn every_command_after_an_interrupted_step(source: bool)
{
    for &command in COMMANDS {
        harness::run(move |t| {
            for arrival in ARRIVALS {
                let case = format!("{command}, completion {arrival:?}");
                let fixture = fixture!("hot_loop");
                let debugger = MacOSBackend::new().expect("backend");
                let faults = debugger.reply_fault_injector();
                let _release = Release(faults.clone());
                let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
                let line = BreakpointLocation::Line {
                    file: "hot_loop.rs".into(),
                    line: fixture.marker_line("spin_line"),
                };
                let call = first_of_two_calls(&mut d, line);
                // The instruction before the call, so the step ends at the call.
                let (thread, _) = run_to(&mut d, BreakpointLocation::Address(call - 4));
                let pc = interrupt_a_step(&mut d, &faults, thread, |d| {
                    if source { d.step_over() } else { d.step_instruction(thread) }
                });
                assert_eq!(pc, call, "{case}");
                let next = successor(&mut d, pc);
                if command == "run to a location" {
                    d.set_breakpoint(BreakpointLocation::Address(call + 4)).expect("the location");
                }
                start_with_a_late_completion(&mut d, &faults, arrival, |d| match command {
                    "continue" | "run to a location" => d.resume(),
                    "next" => d.step_over(),
                    "step" => d.step_into(),
                    _ => d.step_instruction(thread),
                });
                match command {
                    // The program loops on one line, which `next` never leaves.
                    "continue" | "next" => {
                        assert_eq!(d.wait(Some(Duration::from_millis(50))).expect("wait"), None, "{case}");
                        interrupt(&mut d);
                    }
                    "run to a location" => assert_eq!(
                        d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                        Some(StopEvent::Breakpoint { thread, pc: call + 4 }),
                        "{case}"
                    ),
                    _ => {
                        assert_eq!(
                            d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                            Some(StopEvent::SingleStep { thread }),
                            "{case}"
                        );
                        let at = d.read_registers_for(thread).expect("registers").pc;
                        if command == "stepi" {
                            assert_eq!(at, next, "{case}: one instruction");
                        } else {
                            let frame = &d.stack_trace(1).expect("stack")[0];
                            let function = format!("{:?}", frame.symbol);
                            assert!(!function.contains("spin_on_one_line"), "{case}: still in {function}");
                        }
                    }
                }
                assert_settled(&mut d, thread, &case);
            }
        });
    }
}

#[test]
fn a_late_completion_of_a_source_steps_instruction_ends_no_command()
{
    every_command_after_an_interrupted_step(true);
}

#[test]
fn a_late_completion_of_an_instruction_step_ends_no_command()
{
    every_command_after_an_interrupted_step(false);
}

/// `finish` out of a function whose first instruction an interrupted `stepi` reached.
#[test]
fn a_late_completion_does_not_end_finish()
{
    harness::run(|t| {
        for arrival in ARRIVALS {
            let case = format!("completion {arrival:?}");
            let fixture = fixture!("hot_loop");
            let debugger = MacOSBackend::new().expect("backend");
            let faults = debugger.reply_fault_injector();
            let _release = Release(faults.clone());
            let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
            let line = BreakpointLocation::Line {
                file: "hot_loop.rs".into(),
                line: fixture.marker_line("spin_line"),
            };
            let call = first_of_two_calls(&mut d, line);
            let (thread, _) = run_to(&mut d, BreakpointLocation::Address(call));
            interrupt_a_step(&mut d, &faults, thread, |d| d.step_instruction(thread));
            start_with_a_late_completion(&mut d, &faults, arrival, Session::step_out);
            assert_eq!(
                d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                Some(StopEvent::SingleStep { thread }),
                "{case}"
            );
            assert_eq!(d.read_registers_for(thread).expect("registers").pc, call + 4, "{case}");
            assert_settled(&mut d, thread, &case);
        }
    });
}

/// A breakpoint set where the interrupted step ended: the completion is dropped, and the
/// thread's next arrival there is the breakpoint's hit.
#[test]
fn a_breakpoint_where_the_late_completion_is_raised_is_hit()
{
    harness::run(|t| {
        for arrival in ARRIVALS {
            let case = format!("completion {arrival:?}");
            let fixture = fixture!("hot_loop");
            let debugger = MacOSBackend::new().expect("backend");
            let faults = debugger.reply_fault_injector();
            let _release = Release(faults.clone());
            let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
            let line = BreakpointLocation::Line {
                file: "hot_loop.rs".into(),
                line: fixture.marker_line("spin_line"),
            };
            let call = first_of_two_calls(&mut d, line);
            let (thread, _) = run_to(&mut d, BreakpointLocation::Address(call));
            // Into `spin_site`, which the loop calls again and again.
            let pc = interrupt_a_step(&mut d, &faults, thread, |d| d.step_instruction(thread));
            let id = d.set_breakpoint(BreakpointLocation::Address(pc)).expect("breakpoint");
            start_with_a_late_completion(&mut d, &faults, arrival, Session::resume);
            for hits in 1..=2 {
                assert_eq!(
                    d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                    Some(StopEvent::Breakpoint { thread, pc }),
                    "{case}"
                );
                assert_eq!(d.breakpoint(id).expect("listed").hit_count, hits, "{case}");
                assert_settled(&mut d, thread, &case);
                d.resume().expect("continue");
            }
        }
    });
}

/// The macOS backend itself drops a late completion under `continue`, so the session still
/// expects one. The next `stepi` really runs and is interrupted before its completion is
/// published: that one is the user's, and `wait` returns it (review of PR #1539).
#[test]
fn a_real_completion_after_an_unanswered_one_is_returned()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let _release = Release(faults.clone());
        let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
        let line = BreakpointLocation::Line {
            file: "hot_loop.rs".into(),
            line: fixture.marker_line("spin_line"),
        };
        let call = first_of_two_calls(&mut d, line);
        let (thread, _) = run_to(&mut d, BreakpointLocation::Address(call - 4));
        interrupt_a_step(&mut d, &faults, thread, Session::step_over);
        start_with_a_late_completion(&mut d, &faults, Arrival::Running, Session::resume);
        assert_eq!(d.wait(Some(Duration::from_millis(50))).expect("wait"), None);
        interrupt(&mut d);

        interrupt_a_step(&mut d, &faults, thread, |d| d.step_instruction(thread));
        faults.release_stop_publication();
        wait_until("the completion was never published", || faults.has_pending_stop());
        assert_eq!(
            d.wait(Some(STOP_TIMEOUT)).expect("wait"),
            Some(StopEvent::SingleStep { thread }),
            "the step the user asked for was lost"
        );
        assert_settled(&mut d, thread, "after the step");
    });
}
