//! Per-thread stop reasons (#847): when two workers hit one breakpoint at once, the
//! engine reports one stop and queues the other, and the controller's threads response
//! marks both workers as stopped at that breakpoint, the queued one included.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::time::{Duration, Instant};

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, Evaluation, ResumeMode, Target, ThreadInfo};
use ferros_core::values::{Path, ValueCondition};
use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent, ThreadId};
use ferros_macos::exception::ReplyFaultInjector;
use ferros_macos::registers::read_registers_arm64;
use ferros_macos::{MacOSBackend, diagnostics};
use ferros_tests::control::ControlDir;
use ferros_tests::{fixture, harness};

/// How long the test waits for a stop or for both workers to trap.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Releases the exception loop on unwind, even if the first trap has yet to arrive.
struct ReleasePublication(ReplyFaultInjector);

impl Drop for ReleasePublication
{
    fn drop(&mut self)
    {
        self.0.cancel_stop_publication();
    }
}

/// The next stop the controller publishes.
fn next_stop(controller: &Controller) -> StopEvent
{
    loop {
        match controller.next_event(Some(STOP_TIMEOUT)).expect("controller alive") {
            Some(ControllerEvent::Stopped(event)) => return event,
            Some(ControllerEvent::Continued { .. }) => {}
            other => panic!("expected a stop, got {other:?}"),
        }
    }
}

/// The stop reason the controller lists for `thread`.
fn info(infos: &[ThreadInfo], thread: ThreadId) -> &ThreadInfo
{
    infos
        .iter()
        .find(|info| info.thread == thread)
        .unwrap_or_else(|| panic!("thread {thread:?} is not listed: {infos:?}"))
}

/// Both workers stopped together at `worker_body`: one reported and the peer queued.
struct TrappedWorkers
{
    _control: ControlDir,
    controller: Controller,
    breakpoint_id: ferros_core::LogicalBreakpointId,
    worker_line: u32,
    address: ferros_core::Address,
    first: ThreadId,
    second: ThreadId,
    trapped: Vec<ThreadId>,
}

/// Launch `threads` with a breakpoint at `worker_body` and hold stop publication until
/// both workers trap there, guaranteeing one stop is reported and the peer's is queued.
fn trap_both_workers() -> TrappedWorkers
{
    let control = ControlDir::new();
    let fixture = fixture!("threads");
    let worker_line = fixture.marker_line("worker_body");
    let backend = MacOSBackend::new().expect("backend");
    let faults = backend.reply_fault_injector();
    let controller = Controller::spawn(ferros_macos::session_with(backend), ControllerOptions::default()).expect("spawn");
    let gate = format!("--gate={}", control.path().display());
    controller
        .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(gate)))
        .expect("launch");
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Line {
            file: "threads.rs".into(),
            line: worker_line,
        })
        .expect("breakpoint");
    let [site] = breakpoint.sites.as_slice() else {
        panic!("expected one site: {breakpoint:?}");
    };
    let address = site.address;

    // Snapshot the workers while they wait at the gate.
    controller.resume(ResumeMode::Continue).expect("start the workers");
    control.wait("ready-1");
    control.wait("ready-2");
    controller.interrupt().expect("interrupt");
    let event = next_stop(&controller);
    assert!(matches!(event, StopEvent::Interrupted { .. }), "{event:?}");
    let (threads, _) = controller.threads().expect("gated threads");

    // The first kernel request parks the loop before task_suspend, so the other worker
    // traps too even if it was descheduled when the gate opened.
    let _release = ReleasePublication(faults.clone());
    faults.set_stop_publication_deadline(STOP_TIMEOUT * 2);
    faults.pause_next_stop_publication();
    controller.resume(ResumeMode::Continue).expect("resume to the gate");
    control.release("run");
    let deadline = Instant::now() + STOP_TIMEOUT;
    let trapped = loop {
        let trapped: Vec<_> = threads
            .iter()
            .copied()
            .filter(|&thread| {
                let port = u32::try_from(thread.raw()).expect("thread port");
                read_registers_arm64(port).is_ok_and(|registers| registers.pc == address)
                    && diagnostics::thread_is_waiting(thread).unwrap_or(false)
            })
            .collect();
        if trapped.len() == 2 && faults.stop_publication_is_paused() {
            break trapped;
        }
        assert!(Instant::now() < deadline, "both workers did not trap: {trapped:?}");
        std::thread::sleep(Duration::from_millis(1));
    };
    faults.release_stop_publication();

    let first = match next_stop(&controller) {
        StopEvent::Breakpoint { thread, pc } if pc == address => thread,
        other => panic!("expected a breakpoint stop at {address}, got {other:?}"),
    };
    let second = trapped.iter().copied().find(|&worker| worker != first).expect("other worker");
    TrappedWorkers {
        _control: control,
        controller,
        breakpoint_id: breakpoint.id,
        worker_line,
        address,
        first,
        second,
        trapped,
    }
}

/// Both workers trap at `worker_body` before the debugger suspends the task (the
/// exception loop is held until both are seen at the trap). The controller reports one
/// stop, and its threads response gives both workers a breakpoint stop at that
/// breakpoint: the reported one, and the one still queued. The queued stop is still
/// reported by the next continue, without the program running.
#[test]
fn two_workers_at_one_breakpoint_both_report_it()
{
    harness::run(|_| {
        let state = trap_both_workers();
        let (infos, selected) = state.controller.thread_infos().expect("thread infos");
        assert_eq!(selected, Some(state.first));
        for &worker in &state.trapped {
            let reason = info(&infos, worker)
                .stop_reason
                .as_ref()
                .unwrap_or_else(|| panic!("worker {worker:?} has no stop reason: {infos:?}"));
            assert_eq!(reason.breakpoint, Some(state.breakpoint_id), "{infos:?}");
            assert_eq!(
                reason.event,
                StopEvent::Breakpoint {
                    thread: worker,
                    pc: state.address
                },
                "{infos:?}"
            );
            assert_eq!(reason.queued, worker != state.first, "{infos:?}");
        }
        let stopped = infos.iter().filter(|info| info.stop_reason.is_some()).count();
        assert_eq!(stopped, 2, "only the two workers stopped on their own: {infos:?}");

        // Looking did not take the queued stop: the next continue reports it.
        state.controller.resume(ResumeMode::Continue).expect("continue");
        match next_stop(&state.controller) {
            StopEvent::Breakpoint { thread, pc } => {
                assert_eq!((thread, pc), (state.second, state.address));
            }
            other => panic!("expected the queued worker's stop, got {other:?}"),
        }
        let (infos, _) = state.controller.thread_infos().expect("thread infos after the queued stop");
        let reason = info(&infos, state.second).stop_reason.as_ref().expect("the reported worker");
        assert!(!reason.queued, "{infos:?}");
        assert_eq!(reason.breakpoint, Some(state.breakpoint_id), "{infos:?}");
        assert_eq!(infos.iter().filter(|info| info.stop_reason.is_some()).count(), 1, "{infos:?}");
    });
}

/// Regression for #926: when two workers trap at a conditional breakpoint together, one
/// matches and stops while the peer's false-condition hit stays queued. Stepping the
/// stopped worker must judge and swallow the peer's queued hit and complete the step,
/// rather than deferring the peer's hit and auto-resuming all threads to process exit.
#[test]
fn step_into_swallows_queued_false_condition_peer_breakpoint()
{
    harness::run(|_| {
        let state = trap_both_workers();
        let (infos, _) = state.controller.thread_infos().expect("thread infos");
        assert!(
            info(&infos, state.second)
                .stop_reason
                .as_ref()
                .is_some_and(|reason| reason.queued),
            "peer worker must have a queued stop: {infos:?}"
        );

        // Give the breakpoint a condition that matches `first` and is false on `second`,
        // matching the #926 scenario where `first` satisfied the condition and `second`'s
        // false-condition hit is queued behind it.
        let first_id = match state
            .controller
            .evaluate(Path::parse("id").expect("path"))
            .expect("evaluate id")
        {
            Evaluation::Value(value) => value.text,
            other => panic!("expected worker id value, got {other:?}"),
        };
        state
            .controller
            .set_breakpoint_condition(
                state.breakpoint_id,
                Some(ValueCondition::parse(&format!("id == {first_id}")).expect("condition")),
            )
            .expect("set condition");

        // Stepping `first` must swallow `second`'s queued false-condition hit and stop on
        // `first`'s next source line, not auto-resume to process exit.
        state.controller.resume(ResumeMode::StepInto).expect("step into");
        let step_stop = next_stop(&state.controller);
        assert_eq!(
            step_stop,
            StopEvent::SingleStep { thread: state.first },
            "expected first worker to complete step_into"
        );
        let details = state.controller.stop_details(step_stop).expect("step stop details");
        assert!(
            details.position.line.is_some_and(|line| line > state.worker_line),
            "expected step_into to advance past worker_body line {}, got {:?}",
            state.worker_line,
            details.position
        );
        assert_eq!(
            state.controller.breakpoints().expect("breakpoints after step")[0].hit_count,
            2,
            "peer's swallowed queued hit must be counted"
        );

        // Continuing steps the peer over the trap cleanly and runs to exit without
        // re-hitting the breakpoint.
        state.controller.resume(ResumeMode::Continue).expect("continue to exit");
        loop {
            match state.controller.next_event(Some(STOP_TIMEOUT)).expect("controller alive") {
                Some(ControllerEvent::Continued { .. }) => {}
                Some(ControllerEvent::Exited(StopEvent::Exited { code: 0 })) => break,
                other => panic!("expected clean exit, got {other:?}"),
            }
        }
        assert_eq!(
            state.controller.breakpoints().expect("breakpoints after exit")[0].hit_count,
            2,
            "peer step-over must not count another hit"
        );
    });
}
