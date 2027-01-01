//! Breakpoint edits while the target runs (issue #452), on `MockBackend`.
//!
//! A real breakpoint or exit that wins the race against the internal interrupt is
//! scripted with [`MockBackend::script_wins_over_interrupt`]: the mock holds that stop
//! until the interrupt's wait, which is the deterministic stand-in for the native race.

use std::sync::mpsc;
use std::time::Duration;

use ferros_controller::{
    Controller, ControllerEvent, ControllerOptions, Released, Request, Response, ResumeMode, SessionTask, Target,
};
use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::{Address, ProcessId};
use ferros_core::{BreakpointLocation, DebuggerError, Session, SessionState};

use crate::backend_mock::helpers::THREAD;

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
        .with_pid(ProcessId::new(4242))
        .with_thread(THREAD, registers)
        .with_region(Address::new(BASE), "r-x", vec![0; 0x80])
}

fn spawn(mock: &MockBackend, wait_slice: Duration) -> Controller
{
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    Controller::spawn(session, ControllerOptions::new().wait_slice(wait_slice)).expect("spawn")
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

fn interrupt_calls(mock: &MockBackend) -> usize
{
    mock.calls().iter().filter(|call| matches!(call, MockCall::Interrupt)).count()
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
    assert!(matches!(next(controller), ControllerEvent::Continued { .. }));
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

/// The worker blocks inside `task` until the returned sender delivers a message, so the
/// test can queue requests before the worker reads them.
fn block_worker(controller: &Controller) -> (mpsc::Sender<()>, std::thread::JoinHandle<()>)
{
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let requester = controller.requester();
    let thread = std::thread::spawn(move || {
        let _ = requester.request(Request::WithSession(SessionTask::new(move |_session| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        })));
    });
    entered_rx
        .recv_timeout(EVENT_TIMEOUT)
        .expect("the worker reached the blocking task");
    (release_tx, thread)
}

#[test]
fn an_edit_while_an_interrupt_is_outstanding_does_not_interrupt_again()
{
    let mock = mock();
    // Each interrupt call queues its own stop, which the default flag would collapse.
    mock.queue_each_interrupt();
    // The worker blocks in its wait-slice receive, so both interrupts and the edit are
    // served before any of those stops is waited for.
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    continue_running(&controller);

    controller.interrupt().expect("user interrupt");
    controller
        .interrupt()
        .expect("second interrupt while the first is outstanding");
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("edit while the interrupt is outstanding");
    assert_eq!(breakpoint.sites[0].address, SITE);
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));
    assert_quiet(&controller);
    assert_eq!(interrupt_calls(&mock), 1, "a second interrupt would queue another stop");
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all()]);

    controller.resume(ResumeMode::Continue).expect("continue after the pause");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    let extra = controller
        .next_event(Some(Duration::from_millis(50)))
        .expect("controller alive");
    assert!(extra.is_none(), "a queued extra interrupt stop: {extra:?}");
    assert!(controller.status().expect("status").running);
}

/// A user interrupt that reaches the worker while a live edit waits for its own
/// interrupt's stop (quality pass 2026-12-04, finding 2) is answered by that stop: the
/// stop is published and the program is not resumed over it. The worker is held so the
/// edit and the interrupt queue together; the edit is served first and finds the
/// interrupt still in the inbox when its stop arrives.
#[test]
fn an_interrupt_queued_behind_a_live_edit_is_not_resumed_over()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    continue_running(&controller);

    let (release, blocker) = block_worker(&controller);
    let requester = controller.requester();
    let edit = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(SITE)));
    let interrupt = requester.submit(Request::Interrupt);
    release.send(()).expect("release the worker");
    blocker.join().expect("blocking task");

    match edit.recv_timeout(EVENT_TIMEOUT).expect("edit answered") {
        Ok(Response::Breakpoint(breakpoint)) => assert_eq!(breakpoint.sites[0].address, SITE),
        other => panic!("edit: {other:?}"),
    }
    assert!(matches!(
        interrupt.recv_timeout(EVENT_TIMEOUT).expect("interrupt answered"),
        Ok(Response::Done)
    ));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));
    assert_quiet(&controller);
    assert_eq!(
        resumes(&mock),
        vec![ResumeRequest::continue_all()],
        "the program was resumed over the user's interrupt"
    );
    let status = controller.status().expect("status");
    assert!(!status.running);
    assert_eq!(status.state, SessionState::Stopped);
}

/// An interrupt queued behind a `Resume` does not claim a live edit's internal stop
/// (issue #530). Nor one behind any other request that resumes (#1530). The interrupt was
/// sent for the run after that resume, so the edit resumes quietly, the `Resume` is served on a running program as it would have been
/// without the edit (`NotStopped`), and the interrupt then publishes the only `Stopped`.
#[test]
#[allow(clippy::large_stack_arrays, reason = "three requests")]
fn an_interrupt_queued_behind_a_resume_does_not_claim_a_live_edit_stop()
{
    for resuming in [
        Request::Resume(ResumeMode::Continue),
        Request::ResumeWithDeadline {
            mode: ResumeMode::Continue,
            timeout: Duration::from_secs(20),
        },
        Request::RunTo(BreakpointLocation::Address(OTHER)),
    ] {
        let mock = mock();
        // A short slice: the interrupt's stop is awaited by the next slice, not by an edit.
        let controller = spawn(&mock, Duration::from_millis(10));
        controller.start(launch()).expect("launch");
        continue_running(&controller);

        let (release, blocker) = block_worker(&controller);
        let requester = controller.requester();
        let edit = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(SITE)));
        let resume = requester.submit(resuming);
        let interrupt = requester.submit(Request::Interrupt);
        release.send(()).expect("release the worker");
        blocker.join().expect("blocking task");

        match edit.recv_timeout(EVENT_TIMEOUT).expect("edit answered") {
            Ok(Response::Breakpoint(breakpoint)) => assert_eq!(breakpoint.sites[0].address, SITE),
            other => panic!("edit: {other:?}"),
        }
        match resume.recv_timeout(EVENT_TIMEOUT).expect("resume answered") {
            Err(DebuggerError::NotStopped) => {}
            other => panic!("resume of a running program: {other:?}"),
        }
        assert!(matches!(
            interrupt.recv_timeout(EVENT_TIMEOUT).expect("interrupt answered"),
            Ok(Response::Done)
        ));
        assert!(matches!(
            next(&controller),
            ControllerEvent::Stopped(StopEvent::Interrupted { .. })
        ));
        assert_quiet(&controller);
        assert_eq!(interrupt_calls(&mock), 2, "the edit's interrupt, then the user's");
        let status = controller.status().expect("status");
        assert!(!status.running);
        assert_eq!(status.state, SessionState::Stopped);
    }
}

/// An interrupt queued behind a `Detach` does not claim a live edit's internal stop, and
/// the edit does not resume over it either (issue #530): the detach needs the process
/// stopped. The edit keeps the program stopped without publishing that stop, the detach
/// succeeds, and the interrupt gets `NotAttached`. No `Stopped` is published.
#[test]
fn an_interrupt_queued_behind_a_detach_does_not_claim_a_live_edit_stop()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(10));
    controller.start(launch()).expect("launch");
    continue_running(&controller);

    let (release, blocker) = block_worker(&controller);
    let requester = controller.requester();
    let edit = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(SITE)));
    let detach = requester.submit(Request::Detach(ferros_core::DetachMode::Resume));
    let interrupt = requester.submit(Request::Interrupt);
    release.send(()).expect("release the worker");
    blocker.join().expect("blocking task");

    assert!(matches!(
        edit.recv_timeout(EVENT_TIMEOUT).expect("edit answered"),
        Ok(Response::Breakpoint(_))
    ));
    match detach.recv_timeout(EVENT_TIMEOUT).expect("detach answered") {
        Ok(Response::Done) => {}
        other => panic!("detach after the edit: {other:?}"),
    }
    match interrupt.recv_timeout(EVENT_TIMEOUT).expect("interrupt answered") {
        Err(DebuggerError::NotAttached) => {}
        other => panic!("interrupt after the detach: {other:?}"),
    }
    assert_quiet(&controller);
    assert_eq!(interrupt_calls(&mock), 1, "only the edit's interrupt");
    let status = controller.status().expect("status");
    assert!(!status.running);
    assert_eq!(status.state, SessionState::NotStarted);
}

/// When the detach the edit held its stop for fails, the process is still stopped and the
/// queued interrupt publishes that held stop, once.
#[test]
fn a_failed_detach_ahead_of_an_interrupt_publishes_the_held_stop_once()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(10));
    controller.start(launch()).expect("launch");
    continue_running(&controller);
    mock.fail_next(MockCallKind::Detach, BackendError::InvalidState("detach failed".to_owned()));

    let (release, blocker) = block_worker(&controller);
    let requester = controller.requester();
    let edit = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(SITE)));
    let detach = requester.submit(Request::Detach(ferros_core::DetachMode::Resume));
    let interrupt = requester.submit(Request::Interrupt);
    release.send(()).expect("release the worker");
    blocker.join().expect("blocking task");

    assert!(matches!(
        edit.recv_timeout(EVENT_TIMEOUT).expect("edit answered"),
        Ok(Response::Breakpoint(_))
    ));
    assert!(detach.recv_timeout(EVENT_TIMEOUT).expect("detach answered").is_err());
    assert!(matches!(
        interrupt.recv_timeout(EVENT_TIMEOUT).expect("interrupt answered"),
        Ok(Response::Done)
    ));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));
    assert_quiet(&controller);
    assert_eq!(interrupt_calls(&mock), 1, "only the edit's interrupt");
    let status = controller.status().expect("status");
    assert!(!status.running);
    assert_eq!(status.state, SessionState::Stopped);
}

/// A `Release` of an attached process ahead of a queued interrupt is served against the
/// edit's held stop, so it detaches (a running attached process would only be left to the
/// session's drop). The interrupt then gets `NotAttached`, and no `Stopped` is published.
#[test]
fn an_interrupt_queued_behind_an_attached_release_does_not_claim_a_live_edit_stop()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(10));
    controller.start(Target::Attach(ProcessId::new(4242))).expect("attach");
    continue_running(&controller);

    let (release, blocker) = block_worker(&controller);
    let requester = controller.requester();
    let edit = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(SITE)));
    let released = requester.submit(Request::Release);
    let interrupt = requester.submit(Request::Interrupt);
    release.send(()).expect("release the worker");
    blocker.join().expect("blocking task");

    assert!(matches!(
        edit.recv_timeout(EVENT_TIMEOUT).expect("edit answered"),
        Ok(Response::Breakpoint(_))
    ));
    match released.recv_timeout(EVENT_TIMEOUT).expect("release answered") {
        Ok(Response::Released(Some(Released::Detached(pid)))) if pid == ProcessId::new(4242) => {}
        other => panic!("release after the edit: {other:?}"),
    }
    match interrupt.recv_timeout(EVENT_TIMEOUT).expect("interrupt answered") {
        Err(DebuggerError::NotAttached) => {}
        other => panic!("interrupt after the release: {other:?}"),
    }
    assert_quiet(&controller);
    assert_eq!(interrupt_calls(&mock), 1, "only the edit's interrupt");
}

#[test]
fn an_edit_during_a_step_over_is_applied_when_the_step_stops()
{
    let mock = mock();
    // No line table: the source step is one instruction, and its plan stays active
    // until that `SingleStep` is reported.
    mock.hold_scripted_stops(1);
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).expect_resume(ResumeRequest::step(THREAD)));
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::StepOver).expect("step over");
    // A source step runs the selected thread alone (issue #454).
    assert!(matches!(
        next(&controller),
        ControllerEvent::Continued { thread: Some(THREAD) }
    ));

    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("edit while the step runs");
    assert_eq!(breakpoint.sites[0].address, SITE);
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::SingleStep { thread: THREAD })
    ));
    assert_eq!(interrupt_calls(&mock), 0, "interrupting the step would cancel it");
    assert_eq!(resumes(&mock), vec![ResumeRequest::step(THREAD)]);
    let status = controller.status().expect("status");
    assert!(!status.running);
    assert_eq!(status.state, SessionState::Stopped);
    assert_eq!(controller.breakpoints().expect("list").len(), 1);
}

#[test]
fn an_exit_already_queued_when_interrupt_fails_is_reported()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    continue_running(&controller);
    // The worker is blocked in its receive. Queue the exit, then fail the interrupt
    // the edit is about to issue, before that receive wakes.
    mock.script(MockStop::new(StopEvent::Exited { code: 9 }));
    mock.fail_next(
        MockCallKind::Interrupt,
        BackendError::InvalidState("suspend failed".to_owned()),
    );

    let error = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect_err("the process has exited");
    assert!(matches!(error, DebuggerError::NotAttached), "{error:?}");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Exited(StopEvent::Exited { code: 9 })
    ));
    let status = controller.status().expect("status");
    assert_eq!(status.state, SessionState::Exited);
    assert!(!status.running);
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all()]);
}

#[test]
fn coalesce_stops_at_the_first_request_that_is_not_an_edit()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    continue_running(&controller);
    let (release, blocked) = block_worker(&controller);

    let requester = controller.requester();
    let answer_a = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(SITE)));
    let answer_list = requester.submit(Request::Breakpoints);
    let answer_b = requester.submit(Request::SetBreakpoint(BreakpointLocation::Address(OTHER)));
    release.send(()).expect("release the worker");

    let added = match answer_a.recv_timeout(EVENT_TIMEOUT).expect("edit A answered") {
        Ok(Response::Breakpoint(breakpoint)) => breakpoint,
        other => panic!("edit A: {other:?}"),
    };
    let listed = match answer_list.recv_timeout(EVENT_TIMEOUT).expect("list answered") {
        Ok(Response::Breakpoints(list)) => list,
        other => panic!("list: {other:?}"),
    };
    assert!(listed.iter().any(|breakpoint| breakpoint.id == added.id));
    assert!(
        listed
            .iter()
            .all(|breakpoint| breakpoint.sites.iter().all(|site| site.address != OTHER)),
        "the list was answered after edit B: {listed:?}"
    );
    let added_b = match answer_b.recv_timeout(EVENT_TIMEOUT).expect("edit B answered") {
        Ok(Response::Breakpoint(breakpoint)) => breakpoint,
        other => panic!("edit B: {other:?}"),
    };
    assert_eq!(added_b.sites[0].address, OTHER);
    let after = controller.breakpoints().expect("list after both edits");
    assert_eq!(after.len(), 2);
    blocked.join().expect("blocker thread");
}

#[test]
fn an_interrupt_that_produces_no_stop_fails_the_edit_and_stays_running()
{
    let mock = mock();
    mock.drop_interrupts();
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    continue_running(&controller);

    let error = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect_err("the interrupt never stopped the program");
    assert!(
        matches!(error, DebuggerError::Io(ref io) if io.to_string().contains("timed out")),
        "{error:?}"
    );
    let status = controller.status().expect("status");
    assert!(status.running);
    assert_eq!(status.state, SessionState::Running);
    assert_quiet(&controller);
}

/// `edit_breakpoints` while running deletes and adds under one interrupt and one quiet
/// resume, so a moved breakpoint is never absent from both places at once.
#[test]
fn a_batched_edit_while_running_interrupts_once()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    let old = controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("set while stopped");
    continue_running(&controller);

    let edits = controller
        .edit_breakpoints(
            vec![old.id],
            vec![
                BreakpointLocation::Address(OTHER),
                BreakpointLocation::Address(Address::new(BASE + 0x40)),
            ],
        )
        .expect("edit while running");
    assert!(matches!(edits.deleted.as_slice(), [None]), "{edits:?}");
    assert_eq!(edits.added.len(), 2);
    assert_eq!(edits.added[0].as_ref().expect("added").sites[0].address, OTHER);
    assert_quiet(&controller);
    assert_eq!(interrupt_calls(&mock), 1, "one interrupt for the whole edit");
    assert_eq!(resumes(&mock).len(), 2, "the user continue and one quiet resume");
    let addresses: Vec<Address> = controller
        .breakpoints()
        .expect("list")
        .iter()
        .map(|breakpoint| breakpoint.sites[0].address)
        .collect();
    assert_eq!(addresses, vec![OTHER, Address::new(BASE + 0x40)]);
}

/// A failed part does not stop the others.
#[test]
fn a_batched_edit_reports_each_part()
{
    let mock = mock();
    let controller = spawn(&mock, Duration::from_millis(5));
    controller.start(launch()).expect("launch");
    let edits = controller
        .edit_breakpoints(
            vec![ferros_core::LogicalBreakpointId::new(99)],
            vec![BreakpointLocation::Address(SITE)],
        )
        .expect("edit");
    // The failure keeps the session's typed error, not just its text.
    assert!(
        matches!(edits.deleted[0], Some(DebuggerError::BreakpointIdNotFound(99))),
        "{edits:?}"
    );
    assert!(edits.added[0].is_ok(), "{edits:?}");
}

/// An edit during an explicit-thread step into is held for that step's stop, as for the
/// selected thread's steps: interrupting would turn the step into a continue.
#[test]
fn an_edit_during_a_named_thread_step_into_is_applied_when_the_step_stops()
{
    let mock = mock();
    mock.hold_scripted_stops(1);
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).expect_resume(ResumeRequest::step(THREAD)));
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::StepIntoThread(THREAD)).expect("step into");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Continued { thread: Some(THREAD) }
    ));
    controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("edit while the step runs");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::SingleStep { thread: THREAD })
    ));
    assert_eq!(interrupt_calls(&mock), 0, "interrupting the step would cancel it");
}

/// The same for an explicit-thread step out: the return trap's stop is held until the
/// edit arrives, and the edit does not interrupt.
#[test]
fn an_edit_during_a_named_thread_step_out_is_applied_when_the_step_stops()
{
    use crate::backend_mock::helpers::{BREAKPOINT, returning_to_breakpoint};

    let mock = returning_to_breakpoint().with_pid(ProcessId::new(4242));
    let controller = spawn(&mock, Duration::from_secs(30));
    controller.start(launch()).expect("launch");
    let frames = controller.backtrace(8).expect("backtrace").0;
    let caller = frames[1].clone();
    assert_eq!(caller.pc, BREAKPOINT);
    let mut at_return = controller.registers().expect("registers");
    at_return.pc = BREAKPOINT;
    at_return.sp = caller.sp;
    mock.hold_scripted_stops(1);
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: BREAKPOINT,
        })
        .set_registers(THREAD, at_return),
    );
    controller.resume(ResumeMode::StepOutThread(THREAD)).expect("step out");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Continued { thread: Some(THREAD) }
    ));
    controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("edit while the step runs");
    let stop = next(&controller);
    assert!(matches!(stop, ControllerEvent::Stopped(_)), "{stop:?}");
    assert_eq!(interrupt_calls(&mock), 0, "interrupting the step would cancel it");
}
