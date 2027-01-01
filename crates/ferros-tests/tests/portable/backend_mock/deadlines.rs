//! Runs with a deadline (issue #1530), on `MockBackend`.
//!
//! Two things that race have a fixed order here: a stop wins against an interrupt with
//! [`MockBackend::script_wins_over_interrupt`], and a request arrives at an exact point of the
//! worker's loop from [`MockBackend::before_next_wait`] or
//! [`MockBackend::before_next_interrupt`]. No test needs the deadline to pass within a time.

#![allow(clippy::large_stack_arrays, reason = "short lists of cases")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ferros_controller::{
    Controller, ControllerEvent, ControllerOptions, Request, Response, ResumeMode, RunOutcome, SessionTask, Target,
};
use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockState, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, DetachMode, LaunchSpec, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::{Address, ProcessId};
use ferros_core::{BreakpointLocation, DebuggerError, Session};

use crate::backend_mock::helpers::THREAD;

const BASE: u64 = 0x1_0000_0000;
const SITE: Address = Address::new(BASE + 0x20);

/// A deadline no test reaches.
const FAR: Duration = Duration::from_secs(20);
/// A deadline that passes while the program runs.
const SOON: Duration = Duration::from_millis(20);
/// Long enough for any event here; a hang fails instead of blocking.
const EVENT_TIMEOUT: Duration = Duration::from_secs(30);

const SIGNAL: StopEvent = StopEvent::Signal {
    thread: THREAD,
    signal: 11,
};
const INTERRUPTED: StopEvent = StopEvent::Interrupted { thread: Some(THREAD) };

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(BASE);
    MockBackend::new()
        .with_pid(ProcessId::new(4242))
        .with_thread(THREAD, registers)
        .with_region(Address::new(BASE), "r-x", vec![0; 0x80])
}

fn spawn_with(mock: &MockBackend, options: ControllerOptions) -> Controller
{
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    Controller::spawn(session, options).expect("spawn")
}

/// A controller with the mock's program launched and stopped at its entry.
fn launched(mock: &MockBackend) -> Controller
{
    let controller = spawn_with(mock, ControllerOptions::new().wait_slice(Duration::from_millis(5)));
    controller.start(launch()).expect("launch");
    controller
}

fn launch() -> Target
{
    Target::Launch(LaunchSpec::new("/bin/prog"))
}

#[track_caller]
fn run(controller: &Controller, timeout: Duration) -> RunOutcome
{
    controller
        .run_until_stop_or_deadline(ResumeMode::Continue, timeout)
        .expect("the run ends")
}

#[track_caller]
fn next(controller: &Controller) -> ControllerEvent
{
    controller
        .next_event(Some(EVENT_TIMEOUT))
        .expect("controller alive")
        .expect("an event before the timeout")
}

/// The next event is the `Continued` of a run that started.
#[track_caller]
fn assert_continued(controller: &Controller)
{
    let event = next(controller);
    assert!(matches!(event, ControllerEvent::Continued { .. }), "{event:?}");
}

/// The program runs on, with nothing published, well past [`SOON`].
#[track_caller]
fn assert_runs_on(controller: &Controller)
{
    let event = controller.next_event(Some(3 * SOON)).expect("controller alive");
    assert!(event.is_none(), "unexpected event: {event:?}");
    assert!(controller.status().expect("status").running);
}

fn calls(mock: &MockBackend, kind: MockCallKind) -> usize
{
    mock.calls().iter().filter(|call| call.kind() == kind).count()
}

fn interrupts(mock: &MockBackend) -> usize
{
    calls(mock, MockCallKind::Interrupt)
}

// ---- The four ways a run ends ----

#[test]
fn a_stop_before_the_deadline_is_reported_and_ends_it()
{
    let mock = mock();
    mock.script(MockStop::new(SIGNAL));
    let controller = launched(&mock);

    // The stop is taken by the first wait, however late that is.
    let outcome = run(&controller, SOON);
    assert!(
        matches!(&outcome, RunOutcome::Stopped(event) if *event == SIGNAL),
        "{outcome:?}"
    );
    assert!(!outcome.timed_out());
    assert_eq!(outcome.stop(), Some(&SIGNAL));
    assert_eq!(interrupts(&mock), 0);

    // The next run has no deadline, and the last one's does not reach it.
    controller.resume(ResumeMode::Continue).expect("resume");
    assert_continued(&controller);
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 0);
}

#[test]
fn an_exit_before_the_deadline_is_reported_and_the_next_program_has_none()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    let controller = launched(&mock);

    let outcome = run(&controller, SOON);
    assert!(
        matches!(outcome, RunOutcome::Exited(StopEvent::Exited { code: 3 })),
        "{outcome:?}"
    );

    controller.relaunch().expect("relaunch");
    controller.resume(ResumeMode::Continue).expect("resume");
    assert_continued(&controller);
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 0);
}

#[test]
fn a_program_that_hangs_is_interrupted_once_and_can_run_on()
{
    let mock = mock();
    let controller = launched(&mock);

    let started = Instant::now();
    let outcome = run(&controller, SOON);
    assert!(started.elapsed() >= SOON, "stopped before the deadline");
    assert!(
        matches!(&outcome, RunOutcome::TimedOut(event) if *event == INTERRUPTED),
        "{outcome:?}"
    );
    assert!(outcome.timed_out());
    assert_eq!(outcome.stop(), Some(&INTERRUPTED));
    assert_eq!(interrupts(&mock), 1);
    let status = controller.status().expect("status");
    assert!(!status.running);
    assert_eq!(status.last_stop, Some(INTERRUPTED));

    // Without a deadline it runs on, and nothing of the last one is left.
    controller.resume(ResumeMode::Continue).expect("resume");
    assert_continued(&controller);
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 1);

    controller.interrupt().expect("interrupt");
    assert!(matches!(next(&controller), ControllerEvent::Stopped(event) if event == INTERRUPTED));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let outcome = run(&controller, FAR);
    assert!(
        matches!(outcome, RunOutcome::Exited(StopEvent::Exited { code: 0 })),
        "{outcome:?}"
    );
}

#[test]
fn a_timeout_is_an_event_of_its_own_in_place_of_stopped()
{
    let mock = mock();
    let controller = launched(&mock);
    controller
        .resume_with_deadline(ResumeMode::Continue, SOON)
        .expect("resume with a deadline");
    assert_continued(&controller);
    assert!(matches!(next(&controller), ControllerEvent::TimedOut(event) if event == INTERRUPTED));
    assert!(controller.drain_events().is_empty(), "one event ends the run");

    // `wait_for_stop` takes it for a stop too.
    controller
        .resume_with_deadline(ResumeMode::Continue, SOON)
        .expect("resume with a deadline");
    assert_eq!(
        controller.wait_for_stop(Some(EVENT_TIMEOUT)).expect("a stop"),
        Some(INTERRUPTED)
    );
}

// ---- A stop and the deadline at about the same time ----

#[test]
fn a_stop_that_is_there_when_the_deadline_passes_is_taken_first()
{
    let mock = mock();
    mock.script(MockStop::new(SIGNAL));
    let controller = launched(&mock);
    // The deadline has passed before the program first runs.
    let outcome = run(&controller, Duration::ZERO);
    assert!(
        matches!(&outcome, RunOutcome::Stopped(event) if *event == SIGNAL),
        "{outcome:?}"
    );
    assert_eq!(interrupts(&mock), 0, "a stopped program is not interrupted");
}

#[test]
fn a_stop_that_beats_the_deadlines_interrupt_is_reported_and_uses_it_up()
{
    for stop in [SIGNAL, StopEvent::Exited { code: 3 }] {
        let mock = mock();
        mock.script(MockStop::new(stop.clone()));
        // Held until the interrupt was sent; the wait after it finds the stop.
        mock.script_wins_over_interrupt();
        let controller = launched(&mock);
        let outcome = run(&controller, SOON);
        assert!(!outcome.timed_out(), "{outcome:?}");
        assert_eq!(outcome.stop(), Some(&stop));
        assert_eq!(interrupts(&mock), 1);

        if stop.is_terminal() {
            controller.relaunch().expect("relaunch");
        }
        controller.resume(ResumeMode::Continue).expect("resume");
        assert_continued(&controller);
        assert_runs_on(&controller);
        assert_eq!(interrupts(&mock), 1);
    }
}

#[test]
fn a_stop_that_loses_against_the_deadlines_interrupt_is_the_next_runs()
{
    let mock = mock();
    let controller = launched(&mock);
    let outcome = run(&controller, SOON);
    assert!(matches!(outcome, RunOutcome::TimedOut(_)), "{outcome:?}");

    // Another thread's stop was raised as the program was stopped.
    mock.stop_before_next_resume([MockStop::new(SIGNAL)]);
    let outcome = run(&controller, Duration::ZERO);
    assert!(
        matches!(&outcome, RunOutcome::Stopped(event) if *event == SIGNAL),
        "{outcome:?}"
    );
    assert_eq!(interrupts(&mock), 1);
}

// ---- A caller's interrupt and the deadline at about the same time ----

#[test]
fn a_callers_interrupt_sent_before_the_deadline_stays_the_callers()
{
    // The deadline has to pass between the caller's interrupt and its stop. On a busy
    // machine it can pass before the interrupt; that is tried again with more time.
    for timeout in (0..6).map(|attempt| Duration::from_millis(100 << attempt)) {
        let mock = mock();
        let controller = launched(&mock);
        let deadline = Instant::now() + timeout;
        let in_time = Arc::new(AtomicBool::new(false));
        let noted = Arc::clone(&in_time);
        mock.before_next_interrupt(move || {
            noted.store(Instant::now() < deadline, Ordering::SeqCst);
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()) + SOON);
        });
        controller
            .resume_with_deadline(ResumeMode::Continue, timeout)
            .expect("resume with a deadline");
        controller.interrupt().expect("interrupt");
        if !in_time.load(Ordering::SeqCst) {
            continue;
        }
        assert_continued(&controller);
        let event = next(&controller);
        assert!(
            matches!(&event, ControllerEvent::Stopped(event) if *event == INTERRUPTED),
            "{event:?}"
        );
        assert_eq!(interrupts(&mock), 1);
        return;
    }
    panic!("the interrupt was never sent within its deadline");
}

/// What the worker published for a run with a deadline that `requests` were sent during:
/// after the deadline's interrupt was sent, or only once its stop was on its way.
fn with_requests_at_the_deadline(
    stop_on_its_way: bool,
    requests: Vec<Request>,
) -> (
    MockBackend,
    Controller,
    mpsc::Receiver<mpsc::Receiver<Result<Response, DebuggerError>>>,
)
{
    let mock = mock();
    let controller = launched(&mock);
    let requester = controller.requester();
    let (answers, received) = mpsc::channel();
    let send = move || {
        for request in requests {
            // `submit` refuses to run on the worker's thread, where this runs.
            let requester = requester.clone();
            let answer = std::thread::spawn(move || requester.submit(request))
                .join()
                .expect("send a request");
            answers.send(answer).expect("keep the answer");
        }
    };
    if stop_on_its_way {
        let waiting = mock.clone();
        mock.before_next_interrupt(move || waiting.before_next_wait(send));
    } else {
        mock.before_next_interrupt(send);
    }
    controller
        .resume_with_deadline(ResumeMode::Continue, SOON)
        .expect("resume with a deadline");
    assert_continued(&controller);
    (mock, controller, received)
}

#[test]
fn a_callers_interrupt_sent_after_the_deadlines_makes_the_stop_the_callers()
{
    for stop_on_its_way in [false, true] {
        let (mock, controller, answers) = with_requests_at_the_deadline(stop_on_its_way, vec![Request::Interrupt]);
        let event = next(&controller);
        assert!(
            matches!(&event, ControllerEvent::Stopped(event) if *event == INTERRUPTED),
            "stop on its way: {stop_on_its_way}, {event:?}"
        );
        let answer = answers.recv().expect("sent").recv().expect("answered");
        assert!(matches!(answer, Ok(Response::Done)), "{answer:?}");
        assert_eq!(interrupts(&mock), 1, "one interrupt for both");
        assert!(controller.drain_events().is_empty(), "one stop for both");
    }
}

#[test]
fn an_interrupt_behind_a_resume_is_for_the_run_after_the_timeout()
{
    let (mock, controller, _answers) =
        with_requests_at_the_deadline(true, vec![Request::Resume(ResumeMode::Continue), Request::Interrupt]);
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::TimedOut(_)), "{event:?}");
    assert_continued(&controller);
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::Stopped(_)), "{event:?}");
    assert_eq!(interrupts(&mock), 2);
}

// ---- Breakpoint edits during the run ----

#[test]
fn a_breakpoint_edit_does_not_end_the_deadline()
{
    let mock = mock();
    let controller = launched(&mock);
    controller
        .resume_with_deadline(ResumeMode::Continue, 5 * SOON)
        .expect("resume with a deadline");
    controller
        .set_breakpoint(BreakpointLocation::Address(SITE))
        .expect("set while running");
    assert_continued(&controller);
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::TimedOut(_)), "{event:?}");
    // One for the edit and one for the deadline; only the first when the edit came too late.
    assert_eq!(interrupts(&mock), calls(&mock, MockCallKind::Resume));
}

#[test]
fn a_breakpoint_edit_does_not_resume_over_the_deadlines_stop()
{
    let (mock, controller, answers) =
        with_requests_at_the_deadline(false, vec![Request::SetBreakpoint(BreakpointLocation::Address(SITE))]);
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::TimedOut(_)), "{event:?}");
    let answer = answers.recv().expect("sent").recv().expect("answered");
    assert!(matches!(answer, Ok(Response::Breakpoint(_))), "{answer:?}");
    assert_eq!(interrupts(&mock), 1);
    assert_eq!(calls(&mock, MockCallKind::Resume), 1);
}

#[test]
fn an_edit_and_an_interrupt_at_the_deadline_make_the_stop_the_callers()
{
    let (mock, controller, _answers) = with_requests_at_the_deadline(
        false,
        vec![Request::SetBreakpoint(BreakpointLocation::Address(SITE)), Request::Interrupt],
    );
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::Stopped(_)), "{event:?}");
    assert_eq!(interrupts(&mock), 1);
}

#[test]
fn a_run_an_edit_and_a_detach_end_still_has_its_event()
{
    let mock = mock();
    let controller = launched(&mock);
    let requester = controller.requester();
    let (answers, received) = mpsc::channel();
    mock.before_next_wait(move || {
        std::thread::spawn(move || {
            for request in [
                Request::SetBreakpoint(BreakpointLocation::Address(SITE)),
                Request::Detach(DetachMode::Resume),
                Request::Interrupt,
            ] {
                answers.send(requester.submit(request)).expect("keep the answer");
            }
        })
        .join()
        .expect("send the requests");
    });
    let outcome = run(&controller, FAR);
    assert!(
        matches!(&outcome, RunOutcome::Stopped(event) if *event == INTERRUPTED),
        "{outcome:?}"
    );
    let answers: Vec<_> = received.iter().map(|answer| answer.recv().expect("answered")).collect();
    assert!(
        matches!(
            answers.as_slice(),
            [
                Ok(Response::Breakpoint(_)),
                Ok(Response::Done),
                Err(DebuggerError::NotAttached)
            ]
        ),
        "{answers:?}"
    );
}

// ---- A program that cannot be stopped ----

/// As [`launched`], giving the program little time to stop at a deadline.
fn launched_impatiently(mock: &MockBackend) -> Controller
{
    let controller = spawn_with(
        mock,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .deadline_stop_timeout(SOON),
    );
    controller.start(launch()).expect("launch");
    controller
}

#[test]
fn a_program_that_cannot_be_interrupted_is_reported_as_running()
{
    let mock = mock();
    mock.fail_next(MockCallKind::Interrupt, BackendError::Unsupported("taken away".to_owned()));
    let controller = launched_impatiently(&mock);
    let outcome = run(&controller, SOON);
    let RunOutcome::TimedOutRunning(error) = &outcome else {
        panic!("{outcome:?}");
    };
    assert!(error.to_string().contains("taken away"), "{error}");
    assert!(outcome.timed_out());
    assert_eq!(outcome.stop(), None);
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 1, "not tried again");

    // Its run is not over: a stop that comes is its own, and so is a caller's interrupt.
    controller.interrupt().expect("interrupt");
    assert!(matches!(next(&controller), ControllerEvent::Stopped(event) if event == INTERRUPTED));
}

#[test]
fn a_program_that_ends_as_it_is_interrupted_is_reported_as_ended()
{
    let mock = mock();
    mock.fail_next(MockCallKind::Interrupt, BackendError::NotFound("no such process".to_owned()));
    let ending = mock.clone();
    mock.before_next_interrupt(move || ending.script(MockStop::new(StopEvent::Exited { code: 0 })));
    let controller = launched(&mock);
    let outcome = run(&controller, SOON);
    assert!(
        matches!(outcome, RunOutcome::Exited(StopEvent::Exited { code: 0 })),
        "{outcome:?}"
    );
}

#[test]
fn a_stop_that_comes_after_the_program_was_given_up_is_still_the_deadlines()
{
    let mock = mock();
    mock.drop_interrupts();
    let controller = launched_impatiently(&mock);
    let started = Instant::now();
    controller
        .resume_with_deadline(ResumeMode::Continue, SOON)
        .expect("resume with a deadline");
    assert_continued(&controller);
    let event = next(&controller);
    let ControllerEvent::TimedOutRunning(error) = &event else {
        panic!("{event:?}");
    };
    assert!(started.elapsed() >= 2 * SOON, "given up too early");
    assert!(error.to_string().contains("did not stop within 20ms"), "{error}");
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 1);

    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::TimedOut(_)), "{event:?}");
}

#[test]
fn a_program_that_was_given_up_ends_a_plain_wait_with_the_reason()
{
    let mock = mock();
    mock.drop_interrupts();
    let controller = launched_impatiently(&mock);
    controller
        .resume_with_deadline(ResumeMode::Continue, SOON)
        .expect("resume with a deadline");
    let waited = controller.wait_for_stop(Some(EVENT_TIMEOUT));
    assert!(
        matches!(&waited, Err(error) if error.to_string().contains("did not stop")),
        "{waited:?}"
    );
}

#[test]
fn a_program_that_takes_a_while_to_stop_still_timed_out()
{
    let mock = mock();
    let slow = mock.clone();
    // The first waits after the interrupt find nothing.
    mock.before_next_interrupt(move || slow.hold_scripted_stops(3));
    let controller = launched(&mock);
    let outcome = run(&controller, SOON);
    assert!(matches!(outcome, RunOutcome::TimedOut(_)), "{outcome:?}");
    assert_eq!(interrupts(&mock), 1);
}

#[test]
fn a_program_that_cannot_be_waited_for_ends_the_run_with_the_error()
{
    let mock = mock();
    // As many failures in a row as the worker puts up with. The first wait is the resume's.
    for nth in [2, 1, 1, 1, 1] {
        mock.fail_on_nth(MockCallKind::Wait, nth, BackendError::Unsupported("wait failed".to_owned()));
    }
    let controller = launched(&mock);
    let outcome = controller.run_until_stop_or_deadline(ResumeMode::Continue, FAR);
    assert!(
        matches!(&outcome, Err(error) if error.to_string().contains("wait failed")),
        "{outcome:?}"
    );
    assert!(controller.status().expect("status").running, "the run had started");
}

// ---- Durations, and requests that start no run ----

#[test]
fn a_zero_timeout_interrupts_at_once_and_a_maximal_one_never_does()
{
    let mock = mock();
    let controller = launched(&mock);
    let outcome = run(&controller, Duration::ZERO);
    assert!(matches!(outcome, RunOutcome::TimedOut(_)), "{outcome:?}");

    controller
        .resume_with_deadline(ResumeMode::Continue, Duration::MAX)
        .expect("resume without a limit");
    assert_continued(&controller);
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 1);
    controller.interrupt().expect("interrupt");
    assert!(matches!(next(&controller), ControllerEvent::Stopped(_)));
}

#[test]
fn a_deadline_does_not_wait_for_the_end_of_a_long_wait_slice()
{
    let mock = mock();
    let controller = spawn_with(&mock, ControllerOptions::new().wait_slice(FAR));
    controller.start(launch()).expect("launch");
    controller
        .resume_with_deadline(ResumeMode::Continue, SOON)
        .expect("resume with a deadline");
    assert_continued(&controller);
    let event = next(&controller);
    assert!(matches!(event, ControllerEvent::TimedOut(_)), "{event:?}");
    // No wait was allowed to last past the deadline.
    assert!(
        mock.calls()
            .iter()
            .all(|call| !matches!(call, MockCall::Wait(Some(wait)) if *wait > SOON && *wait >= FAR))
    );
}

#[test]
fn a_deadline_that_is_not_near_costs_no_waits()
{
    let mock = mock();
    let controller = spawn_with(&mock, ControllerOptions::new().wait_slice(FAR));
    controller.start(launch()).expect("launch");
    controller
        .resume_with_deadline(ResumeMode::Continue, FAR)
        .expect("resume with a deadline");
    assert_continued(&controller);
    assert_runs_on(&controller);
    // The mock answers at once; the worker then sleeps until a request comes.
    // (The resume itself asks once, without waiting, for a stop that is queued.)
    let waits = mock
        .calls()
        .iter()
        .filter(|call| matches!(call, MockCall::Wait(Some(wait)) if !wait.is_zero()))
        .count();
    assert_eq!(waits, 1);
}

#[test]
fn requests_that_keep_the_worker_busy_do_not_hold_off_the_deadline()
{
    let mock = mock();
    let controller = launched(&mock);
    let requester = controller.requester();
    let (seen, interrupts_seen) = mpsc::channel();
    let counted = mock.clone();
    // Ten requests at once, each of which takes as long as the program may run.
    mock.before_next_wait(move || {
        std::thread::spawn(move || {
            for _ in 0..10 {
                let (mock, seen) = (counted.clone(), seen.clone());
                let _answer = requester.submit(Request::WithSession(SessionTask::new(move |_| {
                    std::thread::sleep(SOON);
                    let _ = seen.send(interrupts(&mock));
                })));
            }
        })
        .join()
        .expect("send the requests");
    });
    let outcome = run(&controller, SOON);
    assert!(matches!(outcome, RunOutcome::TimedOut(_)), "{outcome:?}");
    // The program was interrupted before the last of them, not after all ten.
    let seen: Vec<_> = interrupts_seen.iter().collect();
    assert_eq!(seen.len(), 10);
    assert_eq!(seen.last(), Some(&1), "{seen:?}");
}

#[test]
fn a_request_that_starts_no_run_changes_no_deadline()
{
    let mock = mock();
    let controller = launched(&mock);
    controller
        .resume_with_deadline(ResumeMode::Continue, FAR)
        .expect("resume with a deadline");
    assert_continued(&controller);
    let refused = controller.resume_with_deadline(ResumeMode::Continue, Duration::ZERO);
    assert!(matches!(refused, Err(DebuggerError::NotStopped)), "{refused:?}");
    assert_runs_on(&controller);
    assert_eq!(interrupts(&mock), 0);
    controller.kill().expect("kill");
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));

    // The program is gone: no run, no event, and nothing to interrupt later.
    let refused = controller.run_until_stop_or_deadline(ResumeMode::Continue, Duration::ZERO);
    assert!(matches!(refused, Err(DebuggerError::NotAttached)), "{refused:?}");

    controller.relaunch().expect("relaunch");
    controller
        .resume_with_deadline(ResumeMode::Continue, 5 * SOON)
        .expect("resume with a deadline");
    let refused = controller.resume_with_deadline(ResumeMode::Continue, FAR);
    assert!(refused.is_err() || interrupts(&mock) == 1, "{refused:?}");
    if refused.is_err() {
        assert_continued(&controller);
        let event = next(&controller);
        assert!(matches!(event, ControllerEvent::TimedOut(_)), "{event:?}");
    }
}

#[test]
fn a_step_can_have_a_deadline()
{
    let mock = mock();
    let controller = launched(&mock);
    let step = ResumeMode::StepInstruction(THREAD);
    let outcome = controller.run_until_stop_or_deadline(step, SOON).expect("the step ends");
    assert!(matches!(outcome, RunOutcome::TimedOut(_)), "{outcome:?}");

    // It moved, or its completion would be taken for the late one of the step cut short.
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, Address::new(BASE + 4)));
    let outcome = controller.run_until_stop_or_deadline(step, FAR).expect("the step ends");
    assert!(
        matches!(outcome, RunOutcome::Stopped(StopEvent::SingleStep { .. })),
        "{outcome:?}"
    );
}

// ---- The end of the controller ----

#[test]
fn a_shutdown_ends_a_wait_for_the_deadline_and_releases_the_program()
{
    for attached in [false, true] {
        let mock = mock();
        let controller = spawn_with(&mock, ControllerOptions::new().wait_slice(Duration::from_millis(5)));
        let target = if attached {
            Target::Attach(ProcessId::new(7))
        } else {
            launch()
        };
        controller.start(target).expect("start");
        let requester = controller.requester();
        let (running, started) = mpsc::channel();
        mock.before_next_wait(move || running.send(()).expect("say that it runs"));
        let shutdown = std::thread::spawn(move || {
            started.recv().expect("the program runs");
            requester.shutdown(EVENT_TIMEOUT)
        });
        let outcome = controller.run_until_stop_or_deadline(ResumeMode::Continue, FAR);
        if attached {
            assert!(matches!(outcome, Err(DebuggerError::ControllerStopped)), "{outcome:?}");
        } else {
            assert!(
                matches!(&outcome, Ok(RunOutcome::Exited(event)) if event.is_terminal()),
                "{outcome:?}"
            );
        }
        assert!(shutdown.join().expect("shutdown"), "the session is gone");
        assert_eq!(mock.state(), MockState::NoProcess);
    }
}

#[test]
fn dropping_the_controller_during_the_run_releases_the_program()
{
    let mock = mock();
    let controller = launched(&mock);
    controller
        .resume_with_deadline(ResumeMode::Continue, FAR)
        .expect("resume with a deadline");
    drop(controller);
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(calls(&mock, MockCallKind::Kill), 1);
}
