//! Late completions of instruction steps (issue #1514): an interrupt or another stop ends a
//! command while a thread runs one instruction, and the completion of that instruction comes
//! only with the next command. It must neither end that command nor stand in for one of its
//! steps, and no other stop may be lost with it.

use std::time::Duration;

use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, ImageRole, LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Address, BreakpointLocation, HitCondition, Session};

use crate::backend_mock::helpers::*;
use crate::backend_mock::line_breakpoints::{line_table_image, listed_image};
use crate::backend_mock::stale_return_traps::PEER;

const BASE: Address = Address::new(0x6_0000_0000);

/// Lines 7 to 10 of `steps.rs`, one `nop` each.
pub(crate) const LINES: [Address; 4] = [
    Address::new(0x6_0000_1000),
    Address::new(0x6_0000_1004),
    Address::new(0x6_0000_1008),
    Address::new(0x6_0000_100C),
];

/// Where the function returns to: code without line information.
pub(crate) const RETURN: Address = Address::new(0x6_0000_1100);

const NOP: u32 = 0xD503_201F;

/// `bl` from the second line to the fourth.
const CALL_FOURTH: u32 = 0x9400_0002;

/// `b .`
const BRANCH_TO_SELF: u32 = 0x1400_0000;

pub(crate) const STEPPED: StopEvent = StopEvent::SingleStep { thread: THREAD };

pub(crate) const INTERRUPTED: StopEvent = StopEvent::Interrupted { thread: Some(THREAD) };

const SIGNAL: StopEvent = StopEvent::Signal {
    thread: THREAD,
    signal: 30,
};

/// A launched program with `THREAD` on the first line and `PEER` elsewhere.
pub(crate) fn program() -> (MockBackend, Session, RemoveOnDrop)
{
    let lines: Vec<(u64, &[Address])> = (7..).zip(LINES.chunks(1)).collect();
    let (path, mut code) = line_table_image("ferros-mock-steps", BASE, "steps.rs", &lines);
    let files = RemoveOnDrop(vec![path.clone()]);
    for instruction in code[0x1000..0x1010].chunks_mut(4) {
        instruction.copy_from_slice(&NOP.to_le_bytes());
    }
    let mut stack = vec![0u8; 32];
    stack[8..16].copy_from_slice(&RETURN.value().to_le_bytes());
    let mut registers = arm64_registers();
    registers.pc = LINES[0];
    registers.fp = STACK;
    registers.sp = STACK;
    registers.general[30] = RETURN.value();
    let mut peer = arm64_registers();
    peer.pc = RETURN + 0x40;
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_thread(PEER, peer)
        .with_region(BASE, "r-x", code)
        .with_region(STACK, "rw-", stack)
        .with_image(listed_image(&path, BASE, ImageRole::MainExecutable))
        .with_debug_slots(4);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session.select_thread(THREAD).expect("select the stepping thread");
    (mock, session, files)
}

/// Every command that lets the program run.
const COMMANDS: &[&str] = &[
    "continue",
    "run to a location",
    "finish",
    "next over a call",
    "step into a call",
    "next",
    "step",
    "stepi",
];

/// When the completion of a step that is over comes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Arrival
{
    /// Queued behind the stop that ended the step.
    Queued,
    /// After the next command drained the queue: its resume is refused.
    Refused,
    /// Once the next command runs.
    Running,
}

/// End `command`'s instruction step of `THREAD`, which ran the first line, with an interrupt.
/// The completion is queued behind it if `queued`.
fn interrupt_a_step(mock: &MockBackend, session: &mut Session, command: &str, queued: bool)
{
    let mut stops = vec![
        MockStop::new(INTERRUPTED)
            .set_pc(THREAD, LINES[1])
            .expect_resume(ResumeRequest::step(THREAD)),
    ];
    if queued {
        stops.push(MockStop::new(STEPPED));
    }
    match command {
        "next" => {
            mock.script_simultaneous(stops);
            session.step_over().expect("next");
        }
        "stepi" => {
            mock.script_simultaneous(stops);
            session.step_instruction(THREAD).expect("stepi");
        }
        "continue" => {
            // Off a breakpoint, which takes an instruction step.
            session
                .set_breakpoint(BreakpointLocation::Address(LINES[0]))
                .expect("breakpoint");
            mock.script_simultaneous(stops);
            session.resume().expect("continue");
        }
        other => panic!("unknown command {other}"),
    }
    assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED), "{command}");
    assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, LINES[1]);
}

/// Run `command` from the second line, with the completion of an earlier step arriving as
/// `arrival` says, and require the command's own stop at its own place.
fn assert_runs_past_the_late_step(mock: &MockBackend, session: &mut Session, command: &str, arrival: Arrival, case: &str)
{
    let one = ResumeRequest::step(THREAD);
    let run = ResumeRequest::continue_all();
    let trap = |pc| StopEvent::Breakpoint { thread: THREAD, pc };
    if command.ends_with("call") {
        session
            .write_memory(LINES[1], &CALL_FOURTH.to_le_bytes())
            .expect("a call on the second line");
    }
    // The request, the stop the program makes, where, and what is reported.
    let (request, event, pc, expected) = match command {
        "continue" => (run, INTERRUPTED, LINES[3], INTERRUPTED),
        "run to a location" => {
            session
                .set_breakpoint(BreakpointLocation::Address(LINES[3]))
                .expect("the location");
            (run, trap(LINES[3]), LINES[3], trap(LINES[3]))
        }
        "finish" => (run, trap(RETURN), RETURN, STEPPED),
        "next over a call" => (run, trap(LINES[2]), LINES[2], STEPPED),
        "step into a call" => (one, STEPPED, LINES[3], STEPPED),
        "next" | "step" | "stepi" => (one, STEPPED, LINES[2], STEPPED),
        other => panic!("unknown command {other}"),
    };
    let late = MockStop::new(STEPPED);
    match arrival {
        Arrival::Queued => assert_eq!(mock.pending_len(), 1, "{case}"),
        Arrival::Refused => mock.stop_before_next_resume(vec![late]),
        Arrival::Running => mock.script(late.expect_resume(request.clone())),
    }
    let mut stop = MockStop::new(event).expect_resume(request);
    stop = if command == "finish" {
        let mut returned = session.read_registers_for(THREAD).expect("registers");
        returned.pc = RETURN;
        returned.sp = session.stack_trace(8).expect("stack")[1].sp;
        stop.set_registers(THREAD, returned)
    } else {
        stop.set_pc(THREAD, pc)
    };
    mock.script(stop);
    match command {
        "continue" | "run to a location" => session.resume(),
        "finish" => session.step_out(),
        "next" | "next over a call" => session.step_over(),
        "step" | "step into a call" => session.step_into(),
        _ => session.step_instruction(THREAD),
    }
    .unwrap_or_else(|error| panic!("{case}: {error}"));
    assert_eq!(session.wait(None).expect("wait"), Some(expected), "{case}");
    assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, pc, "{case}");
    assert_eq!(mock.script_len(), 0, "{case}: a scripted stop never came");
    assert_eq!(mock.pending_len(), 0, "{case}");
    assert_eq!(
        session.wait(Some(Duration::ZERO)).expect("drained"),
        None,
        "{case}: reported twice"
    );
}

/// Every command that steps, interrupted, then every command.
#[test]
fn a_late_step_completion_ends_no_later_command()
{
    for interrupted in ["next", "stepi", "continue"] {
        for arrival in [Arrival::Queued, Arrival::Refused, Arrival::Running] {
            for &command in COMMANDS {
                let case = format!("{interrupted} interrupted, then {command}, completion {arrival:?}");
                let (mock, mut session, _files) = program();
                interrupt_a_step(&mock, &mut session, interrupted, arrival == Arrival::Queued);
                assert_runs_past_the_late_step(&mock, &mut session, command, arrival, &case);
            }
        }
    }
}

/// Two threads each owe the completion of a step that is over.
#[test]
fn late_completions_of_two_threads_end_no_later_command()
{
    for arrival in [Arrival::Refused, Arrival::Running] {
        let (mock, mut session, _files) = program();
        interrupt_a_step(&mock, &mut session, "next", false);
        let interrupted = StopEvent::Interrupted { thread: Some(PEER) };
        mock.script(MockStop::new(interrupted.clone()).expect_resume(ResumeRequest::step(PEER)));
        session.step_instruction(PEER).expect("step the other thread");
        assert_eq!(session.wait(None).expect("wait"), Some(interrupted));

        let late = [THREAD, PEER].map(|thread| MockStop::new(StopEvent::SingleStep { thread }));
        if arrival == Arrival::Refused {
            mock.stop_before_next_resume(late);
        } else {
            for stop in late {
                mock.script(stop.expect_resume(ResumeRequest::continue_all()));
            }
        }
        mock.script(MockStop::new(INTERRUPTED).expect_resume(ResumeRequest::continue_all()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED), "{arrival:?}");
        assert_eq!(mock.script_len(), 0, "{arrival:?}");
    }
}

/// Whatever else is raised with the late completion is reported, on the same thread and at
/// the same address too.
#[test]
fn a_stop_that_comes_with_a_late_completion_is_reported()
{
    let breakpoint = |thread, pc| StopEvent::Breakpoint { thread, pc };
    let events = vec![
        (breakpoint(THREAD, LINES[1]), Some(LINES[1])),
        (breakpoint(PEER, LINES[3]), Some(LINES[3])),
        (
            StopEvent::Signal {
                thread: THREAD,
                signal: 30,
            },
            None,
        ),
        (
            StopEvent::Watchpoint {
                thread: THREAD,
                address: STACK,
            },
            None,
        ),
        (StopEvent::Exited { code: 3 }, None),
    ];
    for (event, at) in events {
        for arrival in [Arrival::Queued, Arrival::Refused, Arrival::Running] {
            let case = format!("{event:?}, completion {arrival:?}");
            let (mock, mut session, _files) = program();
            interrupt_a_step(&mock, &mut session, "next", arrival == Arrival::Queued);
            let id = at.map(|at| session.set_breakpoint(BreakpointLocation::Address(at)).expect("breakpoint"));
            // Off a breakpoint at its pc the continue starts with a step.
            let request = if at == Some(LINES[1]) {
                ResumeRequest::step(THREAD)
            } else {
                ResumeRequest::continue_all()
            };
            let late = MockStop::new(STEPPED);
            match arrival {
                Arrival::Queued => mock.script(MockStop::new(event.clone()).expect_resume(request)),
                Arrival::Refused => mock.stop_before_next_resume(vec![late, MockStop::new(event.clone())]),
                Arrival::Running => {
                    mock.script_simultaneous(vec![late.expect_resume(request), MockStop::new(event.clone())]);
                }
            }
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("wait"), Some(event.clone()), "{case}");
            if let Some(id) = id {
                assert_eq!(session.breakpoint(id).expect("listed").hit_count, 1, "{case}");
            }
            assert_eq!(mock.script_len(), 0, "{case}");
            assert_eq!(mock.pending_len(), 0, "{case}");
        }
    }
}

/// The interrupted step had not run its instruction: no completion is owed, and the next one
/// is the new step's.
#[test]
fn a_step_after_one_that_never_ran_is_reported_once()
{
    let (mock, mut session, _files) = program();
    mock.script(MockStop::new(INTERRUPTED).expect_resume(ResumeRequest::step(THREAD)));
    session.step_instruction(THREAD).expect("stepi");
    assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
    let _ = mock.take_calls();
    for (line, reads) in [(1, 1), (2, 0)] {
        mock.script(
            MockStop::new(STEPPED)
                .set_pc(THREAD, LINES[line])
                .expect_resume(ResumeRequest::step(THREAD)),
        );
        session.step_instruction(THREAD).expect("stepi again");
        let _ = mock.take_calls();
        assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
        // Only the first step after one that was cut short looks at the pc.
        let read = |call: &MockCall| matches!(call, MockCall::ReadRegisters(_));
        assert_eq!(
            mock.take_calls().iter().filter(|call| read(call)).count(),
            reads,
            "line {line}"
        );
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("drained"), None);
    }
    assert_eq!(mock.script_len(), 0);
}

/// An instruction that branches to itself completes where it started, like a late step. Such
/// a completion may be the new step's, so it is returned, also behind another stop.
#[test]
fn a_step_of_a_branch_to_itself_is_reported_after_an_interrupted_step()
{
    for signal in [false, true] {
        let (mock, mut session, _files) = program();
        interrupt_a_step(&mock, &mut session, "next", false);
        session
            .write_memory(LINES[1], &BRANCH_TO_SELF.to_le_bytes())
            .expect("a branch to itself");
        let mut stops = vec![MockStop::new(STEPPED)];
        if signal {
            stops.insert(0, MockStop::new(SIGNAL));
        }
        mock.script_simultaneous(stops);
        session.step_instruction(THREAD).expect("stepi");
        if signal {
            assert_eq!(session.wait(None).expect("wait"), Some(SIGNAL));
        }
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), Some(STEPPED), "{signal}");
    }
}

// Entries that are left over (review of PR #1539): the interrupt beat the instruction or the
// backend never raised its completion, so nothing late ever comes, and the completion that
// does come is real.

/// `THREAD` on the second line after an interrupted `next` that owes a completion which never
/// comes, with another command in between if `ran_on`.
fn leftover(ran_on: bool) -> (MockBackend, Session, RemoveOnDrop)
{
    let (mock, mut session, files) = program();
    interrupt_a_step(&mock, &mut session, "next", false);
    if ran_on {
        mock.script(MockStop::new(INTERRUPTED).expect_resume(ResumeRequest::continue_all()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
    }
    (mock, session, files)
}

/// The queued stops `thread_stop_reasons` lists.
fn queued(session: &mut Session) -> Vec<StopEvent>
{
    let reasons = session.thread_stop_reasons().expect("reasons");
    let queued = reasons.into_iter().filter(|reason| reason.queued);
    queued.map(|reason| reason.event).collect()
}

/// Finding 1a: a `stepi` that ran, with its completion behind a signal.
#[test]
fn a_real_completion_behind_another_stop_is_returned()
{
    for ran_on in [false, true] {
        for moved_back in [false, true] {
            let case = format!("ran on: {ran_on}, registers written: {moved_back}");
            let (mock, mut session, _files) = leftover(ran_on);
            mock.script_simultaneous(vec![
                MockStop::new(SIGNAL)
                    .set_pc(THREAD, LINES[2])
                    .expect_resume(ResumeRequest::step(THREAD)),
                MockStop::new(STEPPED),
            ]);
            session.step_instruction(THREAD).expect("stepi");
            assert_eq!(session.wait(None).expect("wait"), Some(SIGNAL), "{case}");
            if moved_back {
                // What the caller writes now says nothing about the step.
                let mut registers = session.read_registers_for(THREAD).expect("registers");
                registers.pc = LINES[1];
                session.write_registers_for(THREAD, &registers).expect("move the thread");
            }
            assert_eq!(queued(&mut session), vec![STEPPED], "{case}");
            assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), Some(STEPPED), "{case}");
            assert_eq!(session.wait(Some(Duration::ZERO)).expect("drained"), None, "{case}");
        }
    }
}

/// The same stops with the thread still where the step found it: the completion is late.
#[test]
fn a_late_completion_behind_another_stop_is_dropped()
{
    let (mock, mut session, _files) = leftover(false);
    mock.script_simultaneous(vec![
        MockStop::new(SIGNAL).expect_resume(ResumeRequest::step(THREAD)),
        MockStop::new(STEPPED),
    ]);
    session.step_instruction(THREAD).expect("stepi");
    assert_eq!(session.wait(None).expect("wait"), Some(SIGNAL));
    assert_eq!(queued(&mut session), []);
    assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), None);
}

/// `PEER` at a breakpoint whose condition is not met, on the fourth line.
fn unmet_breakpoint(session: &mut Session) -> MockStop
{
    session
        .set_breakpoint_with_condition(BreakpointLocation::Address(LINES[3]), Some(HitCondition::Equal(9)))
        .expect("conditional breakpoint");
    MockStop::new(StopEvent::Breakpoint {
        thread: PEER,
        pc: LINES[3],
    })
    .set_pc(PEER, LINES[3])
    .expect_resume(ResumeRequest::step(THREAD))
}

/// Finding 1b: a `stepi` that ran, with its completion behind a stop the session consumes.
#[test]
fn a_real_completion_behind_a_consumed_stop_is_reported()
{
    for ran_on in [false, true] {
        let (mock, mut session, _files) = leftover(ran_on);
        let consumed = unmet_breakpoint(&mut session);
        mock.script_simultaneous(vec![consumed, MockStop::new(STEPPED).set_pc(THREAD, LINES[2])]);
        let _ = mock.take_calls();
        session.step_instruction(THREAD).expect("stepi");
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), Some(STEPPED), "{ran_on}");
        assert_eq!(resumes(&mock), vec![ResumeRequest::step(THREAD)], "{ran_on}");
    }
}

/// Finding 1c: the same for `next`, whose instruction reached a user breakpoint.
#[test]
fn next_stops_at_a_breakpoint_its_step_reached_behind_a_consumed_stop()
{
    for left_over in [false, true] {
        let (mock, mut session, _files) = if left_over {
            leftover(false)
        } else {
            let (mock, mut session, files) = program();
            let mut registers = session.read_registers_for(THREAD).expect("registers");
            registers.pc = LINES[1];
            session.write_registers_for(THREAD, &registers).expect("the second line");
            (mock, session, files)
        };
        let id = session
            .set_breakpoint(BreakpointLocation::Address(LINES[2]))
            .expect("user breakpoint");
        let consumed = unmet_breakpoint(&mut session);
        mock.script_simultaneous(vec![consumed, MockStop::new(STEPPED).set_pc(THREAD, LINES[2])]);
        // Never reached: `next` must not step on.
        mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[3]));
        session.step_over().expect("next");
        let hit = StopEvent::Breakpoint {
            thread: THREAD,
            pc: LINES[2],
        };
        assert_eq!(session.wait(None).expect("wait"), Some(hit), "{left_over}");
        assert_eq!(session.breakpoint(id).expect("listed").hit_count, 1, "{left_over}");
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("drained"), None, "{left_over}");
    }
}

/// Finding 2: a new thread with the id of one that owed a completion. Its first step branches
/// to itself, or comes behind another stop.
#[test]
fn a_reused_thread_id_owes_nothing()
{
    for signal in [false, true] {
        let (mock, mut session, _files) = leftover(false);
        let peer_interrupted = StopEvent::Interrupted { thread: Some(PEER) };
        let mut fresh = session.read_registers_for(THREAD).expect("registers");
        fresh.pc = LINES[2];
        session
            .write_memory(LINES[2], &BRANCH_TO_SELF.to_le_bytes())
            .expect("a branch to itself");
        mock.script(MockStop::new(peer_interrupted.clone()).remove_thread(THREAD));
        mock.script(MockStop::new(peer_interrupted.clone()).add_thread(THREAD, fresh));
        for _ in 0..2 {
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("wait"), Some(peer_interrupted.clone()));
        }
        let mut stops = vec![MockStop::new(STEPPED)];
        if signal {
            stops.insert(0, MockStop::new(SIGNAL));
        }
        mock.script_simultaneous(stops);
        let _ = mock.take_calls();
        session.step_instruction(THREAD).expect("stepi");
        let read = |call: &MockCall| matches!(call, MockCall::ReadRegisters(_));
        assert_eq!(mock.take_calls().iter().filter(|call| read(call)).count(), 1);
        if signal {
            assert_eq!(session.wait(None).expect("wait"), Some(SIGNAL));
        }
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), Some(STEPPED), "{signal}");
        assert_eq!(
            mock.take_calls().iter().filter(|call| read(call)).count(),
            0,
            "nothing to look for"
        );
    }
}

/// Finding 3: a consumed stop beats the completion of an instruction of `next`, which comes
/// while `next` runs over the call after it, on the same line.
#[test]
fn a_completion_late_within_next_does_not_end_it()
{
    let (path, mut code) = line_table_image("ferros-mock-steps", BASE, "steps.rs", &[(7, &LINES[..2]), (8, &LINES[2..3])]);
    let _files = RemoveOnDrop(vec![path.clone()]);
    code[0x1000..0x1004].copy_from_slice(&NOP.to_le_bytes());
    // `bl` to `RETURN`
    code[0x1004..0x1008].copy_from_slice(&0x9400_003F_u32.to_le_bytes());
    let mut registers = arm64_registers();
    registers.pc = LINES[0];
    registers.sp = STACK;
    let mut peer = arm64_registers();
    peer.pc = RETURN + 0x40;
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_thread(PEER, peer)
        .with_region(BASE, "r-x", code)
        .with_image(listed_image(&path, BASE, ImageRole::MainExecutable));
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session.select_thread(THREAD).expect("select the stepping thread");

    let consumed = unmet_breakpoint(&mut session);
    mock.script(consumed.set_pc(THREAD, LINES[1]));
    // `PEER` steps off its breakpoint first, then both run.
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: PEER })
            .set_pc(PEER, LINES[3] + 4)
            .expect_resume(ResumeRequest::step(PEER)),
    );
    mock.script(MockStop::new(STEPPED).expect_resume(ResumeRequest::continue_all()));
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: LINES[2],
        })
        .set_pc(THREAD, LINES[2])
        .expect_resume(ResumeRequest::continue_all()),
    );
    session.step_over().expect("next");
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
    assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, LINES[2]);
    assert_eq!(mock.script_len(), 0);
}

/// `step` into a function without line information, with the completion queued behind a stop
/// the session consumes: it runs to the return address, once, and does not step on inside.
#[test]
fn step_runs_out_of_a_call_it_entered_behind_a_consumed_stop()
{
    let (mock, mut session, _files) = leftover(false);
    // `bl` to `RETURN`
    session
        .write_memory(LINES[1], &0x9400_003F_u32.to_le_bytes())
        .expect("a call on the second line");
    let consumed = unmet_breakpoint(&mut session);
    mock.script_simultaneous(vec![consumed, MockStop::new(STEPPED).set_pc(THREAD, RETURN)]);
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: PEER })
            .set_pc(PEER, LINES[3] + 4)
            .expect_resume(ResumeRequest::step(PEER)),
    );
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: LINES[2],
        })
        .set_pc(THREAD, LINES[2])
        .expect_resume(ResumeRequest::continue_all()),
    );
    session.step_into().expect("step");
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
    assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, LINES[2]);
    assert_eq!(mock.script_len(), 0);
}

/// What is left over costs nothing once it is settled: no register is read for a completion
/// that was dropped before, or after the program ended.
#[test]
fn a_settled_step_costs_no_reads()
{
    let read = |call: &MockCall| matches!(call, MockCall::ReadRegisters(_));
    let (mock, mut session, _files) = program();
    interrupt_a_step(&mock, &mut session, "next", true);
    assert_eq!(session.wait(Some(Duration::ZERO)).expect("dropped"), None);
    for line in [2, 3] {
        mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[line]));
        session.step_instruction(THREAD).expect("stepi");
        let _ = mock.take_calls();
        assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
        assert!(!mock.take_calls().iter().any(read), "line {line}");
    }

    let (mock, mut session, _files) = leftover(false);
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    session.step_instruction(THREAD).expect("stepi");
    let _ = mock.take_calls();
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 3 }));
    assert!(!mock.take_calls().iter().any(read));
}

/// The backend can answer a completion before it publishes it, so the thread may have run its
/// next step by then and raised a second one. One step is reported once.
#[test]
fn two_completions_of_one_run_report_one_step()
{
    let (mock, mut session, _files) = leftover(false);
    mock.script_simultaneous(vec![
        MockStop::new(STEPPED)
            .set_pc(THREAD, LINES[2])
            .expect_resume(ResumeRequest::step(THREAD)),
        MockStop::new(STEPPED),
    ]);
    session.step_instruction(THREAD).expect("stepi");
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
    assert_eq!(queued(&mut session), []);
    mock.script(MockStop::new(INTERRUPTED).expect_resume(ResumeRequest::continue_all()));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
}

/// The interrupt ends the step of a `continue` off a breakpoint, and the trap cannot be put
/// back. The step was not the caller's, so its completion is dropped all the same.
#[test]
fn a_completion_behind_a_failed_rearm_is_dropped()
{
    let (mock, mut session, _files) = program();
    session
        .set_breakpoint(BreakpointLocation::Address(LINES[0]))
        .expect("breakpoint");
    mock.script_simultaneous(vec![
        MockStop::new(INTERRUPTED)
            .set_pc(THREAD, LINES[1])
            .expect_resume(ResumeRequest::step(THREAD)),
        MockStop::new(STEPPED),
    ]);
    // The second write puts the trap back; the first lifts it.
    mock.fail_on_nth(MockCallKind::WriteMemory, 2, BackendError::NotFound("no memory".into()));
    let resumed = session.resume();
    if resumed.is_ok() {
        session.wait(None).expect_err("the trap cannot be put back");
    }
    assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), None);
}

/// A new process owes nothing for the old one's steps.
#[test]
fn a_new_process_has_no_late_completions()
{
    let (mock, mut session, _files) = program();
    interrupt_a_step(&mock, &mut session, "next", false);
    session.kill().expect("kill");
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch again");
    session
        .write_memory(LINES[1], &BRANCH_TO_SELF.to_le_bytes())
        .expect("a branch to itself");
    // One completion is enough, although the pc does not change.
    mock.script(MockStop::new(STEPPED).expect_resume(ResumeRequest::step(THREAD)));
    session.step_instruction(THREAD).expect("stepi");
    assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), Some(STEPPED));
}

/// `stepi` ended by a signal that came with its completion: `wait` still returns that
/// completion while stopped, as `thread_stop_reasons` lists it. A source step's is dropped.
#[test]
fn a_completion_queued_with_the_stop_is_returned_for_a_requested_step_only()
{
    for command in ["stepi", "next", "continue"] {
        let expected = (command == "stepi").then_some(STEPPED);
        let (mock, mut session, _files) = program();
        interrupt_a_step(&mock, &mut session, command, true);
        assert_eq!(
            queued(&mut session),
            expected.clone().into_iter().collect::<Vec<_>>(),
            "{command}"
        );
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), expected, "{command}");
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("wait"), None, "{command}");
    }
}

/// Another thread's breakpoint stop that the session consumes does not end the command: the
/// step's completion behind it is reported.
#[test]
fn a_step_completion_behind_a_consumed_stop_is_reported()
{
    let (mock, mut session, _files) = program();
    session
        .set_breakpoint_with_condition(BreakpointLocation::Address(LINES[3]), Some(HitCondition::Equal(9)))
        .expect("conditional breakpoint");
    mock.script_simultaneous(vec![
        MockStop::new(StopEvent::Breakpoint {
            thread: PEER,
            pc: LINES[3],
        })
        .set_pc(PEER, LINES[3])
        .expect_resume(ResumeRequest::step(THREAD)),
        MockStop::new(STEPPED).set_pc(THREAD, LINES[1]),
    ]);
    session.step_instruction(THREAD).expect("stepi");
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
}

/// The backend gives up an interrupt that meets a stop. When that stop is dropped, the
/// interrupt still ends the command.
#[test]
fn an_interrupt_that_meets_a_late_completion_still_stops()
{
    let (mock, mut session, _files) = program();
    interrupt_a_step(&mock, &mut session, "next", false);
    mock.drop_interrupts();
    mock.script(MockStop::new(STEPPED).expect_resume(ResumeRequest::continue_all()));
    session.resume().expect("continue");
    session.interrupt().expect("interrupt");
    assert!(matches!(
        session.wait(Some(Duration::ZERO)).expect("wait"),
        Some(StopEvent::Interrupted { .. })
    ));
}

/// A stop is dropped only when the thread is known not to have moved.
#[test]
fn a_completion_is_reported_when_the_registers_cannot_be_read()
{
    let (mock, mut session, _files) = program();
    interrupt_a_step(&mock, &mut session, "next", false);
    mock.script(MockStop::new(STEPPED).expect_resume(ResumeRequest::step(THREAD)));
    session.step_instruction(THREAD).expect("stepi");
    mock.fail_next(MockCallKind::ReadRegisters, BackendError::NotFound("no such thread".into()));
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
}
