//! Breakpoint edits while the target runs (issue #452), on `MockBackend`.
//!
//! A real breakpoint or exit that wins the race against the internal interrupt is
//! scripted with [`MockBackend::script_wins_over_interrupt`]: the mock holds that stop
//! until the interrupt's wait, which is the deterministic stand-in for the native race.

use std::time::Duration;

use ferros_core::backend::mock::{MockBackend, MockCall, MockStop, arm64_registers};
use ferros_core::backend::{LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::{Address, ProcessId};
use ferros_core::{BreakpointLocation, DebuggerError, Session, SessionState};

use crate::helpers::THREAD;

const BASE: u64 = 0x1_0000_0000;
const SITE: Address = Address::new(BASE + 0x20);
const OTHER: Address = Address::new(BASE + 0x30);

/// Long enough for any event here; a hang fails instead of blocking.
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(BASE);
    MockBackend::new()
        .with_pid(ProcessId(4242))
        .with_thread(THREAD, registers)
        .with_region(Address::new(BASE), "r-x", vec![0; 0x80])
}

fn spawn(mock: &MockBackend, wait_slice: Duration) -> Controller
{
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    Controller::spawn(
        session,
        ControllerOptions {
            suppress_on_continue: Vec::new(),
            wait_slice,
            ..ControllerOptions::default()
        },
    )
}

fn launch() -> Target
{
    Target::Launch(LaunchSpec::new("/bin/prog"))
}

fn next(controller: &Controller) -> ControllerEvent
{
    controller
        .next_event(Some(EVENT_TIMEOUT))
        .expect("controller alive")
        .expect("an event before the timeout")
}

fn resumes(mock: &MockBackend) -> Vec<ResumeRequest>
{
    mock.calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Resume(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn assert_quiet(controller: &Controller)
{
    let event = controller
        .next_event(Some(Duration::from_millis(30)))
        .expect("controller alive");
    assert!(event.is_none(), "unexpected event: {event:?}");
}

fn continue_running(controller: &Controller)
{
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(controller), ControllerEvent::Continued));
}

/// The program is running and the next scripted stop is held for the internal interrupt.
fn run_holding(mock: &MockBackend, controller: &Controller, stop: MockStop)
{
    mock.script(stop);
    mock.script_wins_over_interrupt();
    controller.start(launch()).expect("launch");
    continue_running(controller);
}

#[test]
fn a_breakpoint_set_while_running_resumes_without_a_stop_or_continued_event()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    continue_running(&controller);

    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("set while running");
    assert_eq!(breakpoint.sites[0].address, SITE);
    assert_quiet(&controller);
    let status = controller.status().expect("status");
    assert!(status.running);
    assert_eq!(status.state, SessionState::Running);
    assert_eq!(
        resumes(&mock),
        vec![ResumeRequest::continue_all(), ResumeRequest::continue_all()]
    );
}

#[test]
fn delete_enable_and_disable_while_running_leave_the_program_running()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("set while stopped");
    controller
        .set_breakpoint(BreakpointLocation::Address(OTHER))
        .expect("second site");
    controller.disable_breakpoint(breakpoint.id).expect("disable while stopped");
    continue_running(&controller);

    controller.enable_breakpoint(breakpoint.id).expect("enable while running");
    assert!(controller.breakpoints().expect("list")[0].enabled);
    assert_quiet(&controller);

    controller.disable_breakpoint(breakpoint.id).expect("disable while running");
    assert!(!controller.breakpoints().expect("list")[0].enabled);
    assert_quiet(&controller);

    controller.delete_breakpoint(breakpoint.id).expect("delete while running");
    assert_eq!(controller.breakpoints().expect("list").len(), 1);
    assert_quiet(&controller);
    assert!(controller.status().expect("status").running);
    assert_eq!(resumes(&mock).len(), 4, "one user continue and three quiet resumes");
}

#[test]
fn a_breakpoint_hit_that_beats_the_internal_interrupt_is_reported()
{
    let mock = mock();
    let hit = StopEvent::Breakpoint {
        thread: THREAD,
        pc: SITE,
    };
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    let existing = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("plant the trap");
    mock.script(MockStop::new(hit.clone()).set_pc(THREAD, SITE));
    mock.script_wins_over_interrupt();
    continue_running(&controller);

    let added = controller
        .set_breakpoint(BreakpointLocation::Address(OTHER))
        .expect("edit while the hit wins the race");
    assert!(matches!(next(&controller), ControllerEvent::Stopped(ref event) if event == &hit));
    let status = controller.status().expect("status");
    assert_eq!(status.state, SessionState::Stopped);
    assert!(!status.running);
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all()]);
    let list = controller.breakpoints().expect("list");
    assert_eq!(list[0].id, existing.id);
    assert_eq!(list[0].hit_count, 1, "the raced hit is counted");
    assert_eq!(list[1].id, added.id);
    assert_eq!(list[1].hit_count, 0);
    let details = controller.stop_details(hit).expect("details");
    assert_eq!(details.breakpoint.map(|found| found.id), Some(existing.id));
}

#[test]
fn an_exit_during_the_internal_interrupt_is_not_resumed()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    run_holding(&mock, &controller, MockStop::new(StopEvent::Exited { code: 4 }));

    let error = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect_err("the process has exited");
    assert!(matches!(error, DebuggerError::NotAttached), "{error:?}");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Exited(StopEvent::Exited { code: 4 })
    ));
    let status = controller.status().expect("status");
    assert_eq!(status.state, SessionState::Exited);
    assert!(!status.running);
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all()]);
}

#[test]
fn an_edit_while_the_user_has_paused_does_not_resume()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    continue_running(&controller);
    controller.interrupt().expect("user interrupt");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));

    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("edit while paused");
    assert_eq!(breakpoint.sites[0].address, SITE);
    assert_quiet(&controller);
    let status = controller.status().expect("status");
    assert_eq!(status.state, SessionState::Stopped);
    assert!(!status.running);
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all()]);
}

#[test]
fn a_user_interrupt_observed_by_a_breakpoint_edit_is_not_resumed()
{
    let mock = mock();
    // The worker blocks in its wait-slice receive, so both requests are served before
    // the interrupt's stop is waited for.
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    continue_running(&controller);

    controller.interrupt().expect("user interrupt, stop not published yet");
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("edit while the interrupt is outstanding");
    assert_eq!(breakpoint.sites[0].address, SITE);
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));
    let status = controller.status().expect("status");
    assert_eq!(status.state, SessionState::Stopped);
    assert!(!status.running);
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all()]);
}

#[test]
fn an_internal_interrupt_does_not_reinject_a_delivered_signal()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    continue_running(&controller);
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Signal {
            thread: THREAD,
            signal: 11
        })
    ));
    continue_running(&controller);

    controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("set while running");
    assert_quiet(&controller);
    assert_eq!(
        resumes(&mock),
        vec![
            ResumeRequest::continue_all(),
            ResumeRequest::continue_all().with_signal(THREAD, 11),
            ResumeRequest::continue_all(),
        ]
    );
}

#[test]
fn a_breakpoint_with_no_process_stays_pending()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Line {
            file: "loop_counter.rs".into(),
            line: 1,
        })
        .expect("pending breakpoint");
    assert!(breakpoint.pending.is_some(), "{breakpoint:?}");
    assert!(breakpoint.sites.is_empty(), "{breakpoint:?}");
    assert!(!mock.calls().iter().any(|call| matches!(call, MockCall::Interrupt)));
}
