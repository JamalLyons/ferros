//! Per-thread stop reasons (#847): when two workers hit one breakpoint at once, the
//! engine reports one stop and queues the other, and the controller's threads response
//! marks both workers as stopped at that breakpoint, the queued one included.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::time::{Duration, Instant};

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target, ThreadInfo};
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

/// Both workers trap at `worker_body` before the debugger suspends the task (the
/// exception loop is held until both are seen at the trap). The controller reports one
/// stop, and its threads response gives both workers a breakpoint stop at that
/// breakpoint: the reported one, and the one still queued. The queued stop is still
/// reported by the next continue, without the program running.
#[test]
fn two_workers_at_one_breakpoint_both_report_it()
{
    harness::run(|_| {
        let control = ControlDir::new();
        let fixture = fixture!("threads");
        let backend = MacOSBackend::new().expect("backend");
        let faults = backend.reply_fault_injector();
        let controller =
            Controller::spawn(ferros_macos::session_with(backend), ControllerOptions::default()).expect("spawn");
        let gate = format!("--gate={}", control.path().display());
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(gate)))
            .expect("launch");
        let breakpoint = controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "threads.rs".into(),
                line: fixture.marker_line("worker_body"),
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
        let (infos, selected) = controller.thread_infos().expect("thread infos");
        assert_eq!(selected, Some(first));
        for &worker in &trapped {
            let reason = info(&infos, worker)
                .stop_reason
                .as_ref()
                .unwrap_or_else(|| panic!("worker {worker:?} has no stop reason: {infos:?}"));
            assert_eq!(reason.breakpoint, Some(breakpoint.id), "{infos:?}");
            assert_eq!(
                reason.event,
                StopEvent::Breakpoint {
                    thread: worker,
                    pc: address
                },
                "{infos:?}"
            );
            assert_eq!(reason.queued, worker != first, "{infos:?}");
        }
        let stopped = infos.iter().filter(|info| info.stop_reason.is_some()).count();
        assert_eq!(stopped, 2, "only the two workers stopped on their own: {infos:?}");

        // Looking did not take the queued stop: the next continue reports it.
        let second = trapped.iter().copied().find(|&worker| worker != first).expect("other worker");
        controller.resume(ResumeMode::Continue).expect("continue");
        match next_stop(&controller) {
            StopEvent::Breakpoint { thread, pc } => {
                assert_eq!((thread, pc), (second, address));
            }
            other => panic!("expected the queued worker's stop, got {other:?}"),
        }
        let (infos, _) = controller.thread_infos().expect("thread infos after the queued stop");
        let reason = info(&infos, second).stop_reason.as_ref().expect("the reported worker");
        assert!(!reason.queued, "{infos:?}");
        assert_eq!(reason.breakpoint, Some(breakpoint.id), "{infos:?}");
        assert_eq!(infos.iter().filter(|info| info.stop_reason.is_some()).count(), 1, "{infos:?}");
    });
}
