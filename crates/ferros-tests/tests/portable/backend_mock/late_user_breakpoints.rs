//! Late stops of breakpoints the user deleted or disabled (issue #1498): an interrupt stops a
//! thread as it reaches the breakpoint, the user removes it, and its stop comes only under the
//! next command. Nothing may be reported for it, and a breakpoint set there again must lose
//! no hit.

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::backend::mock::{MockBackend, MockCallKind, MockStop};
use ferros_core::backend::{BackendError, LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{BreakpointLocation, HitCondition, LogicalBreakpointId, Session};

use crate::backend_mock::helpers::*;
use crate::backend_mock::stale_return_traps::*;

/// `THREAD` interrupted as it reached the user's breakpoint at `CALL`, whose stop is still to
/// come. The breakpoint is still set.
fn interrupted_at_a_user_breakpoint(hardware: bool) -> (MockBackend, Session, RemoveOnDrop, LogicalBreakpointId)
{
    let (mock, mut session, files) = late_program();
    let location = BreakpointLocation::Address(CALL);
    let id = if hardware {
        session.set_hardware_breakpoint(location, None)
    } else {
        session.set_breakpoint(location)
    }
    .expect("user breakpoint");
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }).set_pc(THREAD, CALL));
    session.resume().expect("continue");
    assert!(matches!(
        session.wait(None).expect("interrupt"),
        Some(StopEvent::Interrupted { .. })
    ));
    (mock, session, files, id)
}

fn interrupted_event() -> StopEvent
{
    StopEvent::Interrupted { thread: Some(THREAD) }
}

/// Run `command` with the late stop of `CALL` arriving first, and require its own stop.
fn assert_runs_past_the_late_stop(command: &str, mock: &MockBackend, session: &mut Session, case: &str)
{
    let stepped = StopEvent::SingleStep { thread: THREAD };
    let returned = MockStop::new(StopEvent::Breakpoint {
        thread: THREAD,
        pc: AFTER_CALL,
    })
    .set_pc(THREAD, AFTER_CALL);
    let instruction = MockStop::new(stepped.clone()).set_pc(THREAD, AFTER_CALL);
    let (request, stop, expected) = match command {
        "continue" => (
            ResumeRequest::continue_all(),
            MockStop::new(interrupted_event()),
            interrupted_event(),
        ),
        "next" => (ResumeRequest::continue_all(), returned, stepped),
        "stepi" => (ResumeRequest::step(THREAD), instruction, stepped),
        "step" => {
            // A `nop` for the call: the step lands on the next line at once.
            session
                .write_memory(CALL, &0xD503_201F_u32.to_le_bytes())
                .expect("a `nop` for the call");
            (ResumeRequest::step(THREAD), instruction, stepped)
        }
        other => panic!("unknown command {other}"),
    };
    mock.script(late_trap(request.clone()));
    mock.script(stop.expect_resume(request));
    match command {
        "continue" => session.resume(),
        "next" => session.step_over(),
        "stepi" => session.step_instruction(THREAD),
        _ => session.step_into(),
    }
    .unwrap_or_else(|error| panic!("{case}: {error}"));
    assert_eq!(session.wait(None).expect("wait"), Some(expected), "{case}");
    assert_eq!(mock.script_len(), 0, "{case}");
    assert!(session.address_traps().iter().all(|trap| !trap.enabled), "{case}");
}

/// Delete or disable, software or hardware, then every command.
#[test]
fn a_removed_user_breakpoints_late_stop_ends_no_command()
{
    for hardware in [false, true] {
        for delete in [false, true] {
            for command in "continue next step stepi".split(' ') {
                let case = format!("hardware: {hardware}, delete: {delete}, {command}");
                let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(hardware);
                if delete {
                    session.delete_breakpoint(id).expect("delete");
                } else {
                    session.disable_breakpoint(id).expect("disable");
                }
                assert_runs_past_the_late_stop(command, &mock, &mut session, &case);
                if !delete {
                    assert_eq!(session.breakpoint(id).expect("listed").hit_count, 0, "{case}");
                }
            }
        }
    }
}

/// With another breakpoint still at the address, the stop is that one's: not dropped.
#[test]
fn a_late_stop_belongs_to_the_breakpoint_still_at_the_address()
{
    for other_hardware in [false, true] {
        for hardware in [false, true] {
            let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(hardware);
            let location = BreakpointLocation::Address(CALL);
            let other = if other_hardware {
                session.set_hardware_breakpoint(location, None)
            } else {
                session.set_breakpoint(location)
            }
            .expect("another breakpoint");
            session.delete_breakpoint(id).expect("delete the first");
            // Away from the breakpoint, so the continue does not step over it first.
            let mut away = session.read_registers_for(THREAD).expect("registers");
            away.pc = LATE_CALLEE;
            session.write_registers_for(THREAD, &away).expect("move the thread");
            mock.script(late_trap(ResumeRequest::continue_all()).set_pc(THREAD, CALL));
            session.resume().expect("continue");
            let case = format!("hardware: {hardware}, other: {other_hardware}");
            assert_eq!(
                session.wait(None).expect("wait"),
                Some(StopEvent::Breakpoint {
                    thread: THREAD,
                    pc: CALL
                }),
                "{case}"
            );
            assert_eq!(session.breakpoint_hit().expect("hit").id, other, "{case}");
            assert_eq!(session.breakpoint(other).expect("listed").hit_count, 1, "{case}");
        }
    }
}

/// A breakpoint set again where one was deleted, with a hit condition: every hit counts, and
/// the one the condition names stops.
#[test]
fn a_hit_condition_set_at_a_removed_address_counts_every_hit()
{
    for hardware in [false, true] {
        let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(hardware);
        session.delete_breakpoint(id).expect("delete");
        assert_runs_past_the_late_stop("next", &mock, &mut session, "the late stop first");
        let location = BreakpointLocation::Address(CALL);
        let condition = Some(HitCondition::Equal(3));
        let again = if hardware {
            session.set_hardware_breakpoint(location, condition)
        } else {
            session.set_breakpoint_with_condition(location, condition)
        }
        .expect("set again");
        let hit = StopEvent::Breakpoint {
            thread: THREAD,
            pc: CALL,
        };
        for count in 1..=3 {
            mock.script(
                MockStop::new(hit.clone())
                    .set_pc(THREAD, CALL)
                    .expect_resume(ResumeRequest::continue_all()),
            );
            if count < 3 {
                // Off the breakpoint, before the continue the condition asks for.
                mock.script(
                    MockStop::new(StopEvent::SingleStep { thread: THREAD })
                        .set_pc(THREAD, AFTER_CALL)
                        .expect_resume(ResumeRequest::step(THREAD)),
                );
            }
        }
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("third hit"), Some(hit), "hardware: {hardware}");
        assert_eq!(session.breakpoint(again).expect("listed").hit_count, 3);
        assert_eq!(mock.script_len(), 0);
    }
}

/// The program's memory cannot be read, for example because its library was unloaded: that
/// says nothing about a trap, so the stop is reported rather than lost.
#[test]
fn a_stop_is_reported_when_the_removed_address_cannot_be_read()
{
    let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(false);
    session.delete_breakpoint(id).expect("delete");
    mock.script(late_trap(ResumeRequest::continue_all()));
    session.resume().expect("continue");
    mock.fail_next(
        MockCallKind::ReadMemory,
        BackendError::NotFound(format!("{CALL} is not mapped")),
    );
    assert_eq!(
        session.wait(None).expect("wait"),
        Some(StopEvent::Breakpoint {
            thread: THREAD,
            pc: CALL
        })
    );
}

/// A signal waiting for delivery is sent once, by the restart that lets its thread run, not
/// again by the restart after a late stop.
#[test]
fn a_restart_after_a_late_stop_delivers_a_waiting_signal_once()
{
    const SIGNAL: i32 = 30;
    let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(false);
    session.delete_breakpoint(id).expect("delete");
    session.set_signal_pass(SIGNAL, true);
    let signal = MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: SIGNAL,
    });
    // The signal comes during an instruction step and waits, also across the late stop.
    mock.script(signal.expect_resume(ResumeRequest::step(THREAD)));
    mock.script(late_trap(ResumeRequest::step(THREAD)));
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: THREAD })
            .set_pc(THREAD, AFTER_CALL)
            .expect_resume(ResumeRequest::step(THREAD)),
    );
    session.step_instruction(THREAD).expect("step");
    assert_eq!(
        session.wait(None).expect("stepped"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );

    let _ = mock.take_calls();
    mock.script(late_trap(ResumeRequest::continue_all().with_raised(THREAD, SIGNAL)));
    mock.script(MockStop::new(interrupted_event()).expect_resume(ResumeRequest::continue_all()));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("wait"), Some(interrupted_event()));
    assert_eq!(resumes(&mock).len(), 2);
}

/// A stop the session makes up itself (the interrupt the late stop swallowed) ends the run as
/// a real one does: the next late stop of the same thread and address is dropped too.
#[test]
fn a_late_stop_after_a_swallowed_interrupt_is_dropped_again()
{
    let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(false);
    session.delete_breakpoint(id).expect("delete");
    mock.drop_interrupts();
    mock.script(late_trap(ResumeRequest::continue_all()));
    session.resume().expect("continue");
    session.interrupt().expect("interrupt");
    assert!(matches!(
        session.wait(Some(Duration::ZERO)).expect("the interrupt"),
        Some(StopEvent::Interrupted { .. })
    ));
    assert_runs_past_the_late_stop("continue", &mock, &mut session, "second late stop");
}

/// The same after a step's completion the session makes up, when a passed signal's stop took
/// the place of the real one.
#[test]
fn a_late_stop_after_a_step_completed_by_a_signal_is_dropped_again()
{
    let (mock, mut session, _files, id) = interrupted_at_a_user_breakpoint(false);
    session.delete_breakpoint(id).expect("delete");
    session.set_signal_pass(30, true);
    mock.script(late_trap(ResumeRequest::step(THREAD)));
    mock.script(
        MockStop::new(StopEvent::Signal {
            thread: THREAD,
            signal: 30,
        })
        .set_pc(THREAD, AFTER_CALL)
        .expect_resume(ResumeRequest::step(THREAD)),
    );
    session.step_instruction(THREAD).expect("step");
    assert_eq!(
        session.wait(None).expect("stepped"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    mock.script(stale_trap_stop(THREAD, CALL).set_pc(THREAD, CALL));
    mock.script(MockStop::new(interrupted_event()));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("wait"), Some(interrupted_event()));
}

// Edits while the program runs, and a run to a location, through the controller.

const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

/// A controller on `late_program`'s mock, launched and stopped.
fn controller() -> (MockBackend, Controller, RemoveOnDrop)
{
    let (mock, session, files) = late_program();
    drop(session);
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let options = ControllerOptions::new().wait_slice(Duration::from_millis(5));
    let controller = Controller::spawn(session, options).expect("spawn");
    controller
        .start(Target::Launch(LaunchSpec::new("/bin/prog")))
        .expect("launch");
    (mock, controller, files)
}

fn next_event(controller: &Controller) -> ControllerEvent
{
    controller
        .next_event(Some(EVENT_TIMEOUT))
        .expect("controller alive")
        .expect("an event before the timeout")
}

/// The program must be running, and stay so past every scripted stop.
fn assert_still_running(mock: &MockBackend, controller: &Controller, case: &str)
{
    let event = controller
        .next_event(Some(Duration::from_millis(60)))
        .expect("controller alive");
    assert!(event.is_none(), "{case}: unexpected event {event:?}");
    assert!(controller.status().expect("status").running, "{case}");
    assert_eq!(mock.script_len(), 0, "{case}: the late stop never came");
}

#[test]
fn a_breakpoint_removed_while_running_reports_no_late_stop()
{
    for delete in [false, true] {
        let (mock, controller, _files) = controller();
        let id = controller
            .set_breakpoint(BreakpointLocation::Address(CALL))
            .expect("breakpoint")
            .id;
        // The edit's own interrupt stops the thread as it reaches the breakpoint.
        mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }).set_pc(THREAD, CALL));
        mock.script_wins_over_interrupt();
        controller.resume(ResumeMode::Continue).expect("continue");
        assert!(matches!(next_event(&controller), ControllerEvent::Continued { .. }));
        mock.script(late_trap(ResumeRequest::continue_all()));
        if delete {
            controller.delete_breakpoint(id).expect("delete while running");
        } else {
            controller.disable_breakpoint(id).expect("disable while running");
        }
        assert_still_running(&mock, &controller, &format!("delete: {delete}"));
    }
}

#[test]
fn an_interrupted_run_to_a_location_reports_no_late_stop_of_its_breakpoint()
{
    let (mock, controller, _files) = controller();
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }).set_pc(THREAD, CALL));
    controller.run_to(BreakpointLocation::Address(CALL)).expect("run to");
    assert!(matches!(next_event(&controller), ControllerEvent::Continued { .. }));
    assert!(matches!(next_event(&controller), ControllerEvent::Stopped { .. }));
    assert!(controller.breakpoints().expect("list").is_empty(), "deleted at the stop");
    mock.script(late_trap(ResumeRequest::continue_all()));
    controller.resume(ResumeMode::Continue).expect("continue");
    assert!(matches!(next_event(&controller), ControllerEvent::Continued { .. }));
    assert_still_running(&mock, &controller, "after the run-to");
}

/// Running to the same location again stops there once, at its real hit.
#[test]
fn a_second_run_to_the_same_location_still_stops_there()
{
    let (mock, controller, _files) = controller();
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }));
    controller.run_to(BreakpointLocation::Address(CALL)).expect("run to");
    assert!(matches!(next_event(&controller), ControllerEvent::Continued { .. }));
    assert!(matches!(next_event(&controller), ControllerEvent::Stopped { .. }));
    let hit = StopEvent::Breakpoint {
        thread: THREAD,
        pc: CALL,
    };
    mock.script(MockStop::new(hit.clone()).set_pc(THREAD, CALL));
    controller.run_to(BreakpointLocation::Address(CALL)).expect("run to again");
    assert!(matches!(next_event(&controller), ControllerEvent::Continued { .. }));
    let event = next_event(&controller);
    assert!(format!("{event:?}").contains(&format!("{hit:?}")), "{event:?}");
}
