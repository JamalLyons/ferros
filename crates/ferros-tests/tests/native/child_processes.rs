//! Children of the debugged process run without the debugger (issue #1392).
//!
//! A child inherits the traps ferros planted and its exception port. The exception loop
//! lets such a child go: its original instructions and exception ports are put back, and
//! nothing it does stops or suspends the debugged process. The first acceptance test is
//! `breakpoints::forked_child_ignores_parent_breakpoints`.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{BreakpointLocation, ResumeRequest, Session, SessionState, StopEvent, ThreadAction};
use ferros_tests::control::ControlDir;
use ferros_tests::harness::{self, Debuggee, TestContext};
use ferros_tests::symbols::function_address;
use ferros_tests::{Fixture, fixture};

/// How long a test waits for one stop or for output.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// `SIGCHLD` on macOS.
const SIGCHLD: i32 = 20;

/// The next stop within [`STOP_TIMEOUT`] other than the parent's SIGCHLD, which is reported
/// until #1391; panics on a timeout.
fn next_stop(session: &mut Session) -> StopEvent
{
    loop {
        match session.wait(Some(STOP_TIMEOUT)).expect("wait") {
            Some(StopEvent::Signal { signal: SIGCHLD, .. }) => session.resume().expect("resume from SIGCHLD"),
            Some(stop) => return stop,
            None => panic!("no stop within {STOP_TIMEOUT:?}"),
        }
    }
}

/// Launch the fixture in `mode` with a breakpoint in `hit_me`.
fn launch_with_breakpoint(t: &TestContext, fixture: &Fixture, mode: &str) -> Debuggee
{
    let mut d = t.launch_with_args(fixture, &[mode]);
    let hit_me = function_address(&mut d, fixture, "hit_me");
    d.set_breakpoint(BreakpointLocation::Address(hit_me)).expect("breakpoint");
    d
}

/// Resume to the parent's own call of `hit_me`, the only stop, then to its exit. The child's
/// output and `status` must be there by the time the parent stops.
fn expect_only_the_parent_stops(d: &mut Debuggee, child_output: &str, status: &str)
{
    d.resume().expect("resume");
    let stop = next_stop(d);
    let StopEvent::Breakpoint { thread, .. } = stop else {
        panic!("expected the parent's breakpoint, got {stop:?}, stdout: {}", d.stdout());
    };
    assert!(
        d.threads().expect("threads").contains(&thread),
        "the stop names thread {thread}, which is not the parent's"
    );
    for expected in [child_output, status] {
        assert!(
            d.wait_for_stdout(expected, STOP_TIMEOUT),
            "the parent stopped before {expected:?}, stdout: {}",
            d.stdout()
        );
    }
    d.resume().expect("resume from the parent's breakpoint");
    assert_eq!(next_stop(d), StopEvent::Exited { code: 0 });
    assert_eq!(d.state(), SessionState::Exited);
    assert!(d.wait_for_stdout("hit_me: parent", STOP_TIMEOUT), "stdout: {}", d.stdout());
}

/// A breakpoint in code a `pre_exec` closure calls does not hang the child's start.
#[test]
fn a_breakpoint_reached_by_a_pre_exec_closure_does_not_hang()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let mut d = launch_with_breakpoint(t, &fixture, "pre-exec");
        expect_only_the_parent_stops(&mut d, "hit_me: pre_exec", "child status: exit status: 7");
        assert!(d.stdout().contains("exec child ran"), "stdout: {}", d.stdout());
    });
}

/// Another thread of the parent runs on while and after the child is let go.
#[test]
fn other_threads_of_the_parent_run_on()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let mut d = launch_with_breakpoint(t, &fixture, "fork-peer");
        expect_only_the_parent_stops(&mut d, "hit_me: child", "child status: exit status: 7");
        assert!(d.stdout().contains("peer ran on"), "stdout: {}", d.stdout());
    });
}

/// A child started without a closure has none of the traps, but it does have the exception
/// port. Its crash is its own: the parent sees the signal and never stops for it.
#[test]
fn a_crash_of_a_spawned_child_is_not_a_stop_of_the_parent()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let mut d = launch_with_breakpoint(t, &fixture, "crash");
        expect_only_the_parent_stops(&mut d, "", "child status: signal: 5 (SIGTRAP)");
    });
}

/// Letting a child go does not take away an exception handler it installed itself.
#[test]
fn a_child_keeps_its_own_exception_handler()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let mut d = launch_with_breakpoint(t, &fixture, "fork-handler");
        expect_only_the_parent_stops(&mut d, "own handler kept: true", "child status: exit status: 7");
    });
}

/// A child does not stop at, or die of, a hardware breakpoint of the parent.
#[test]
fn a_forked_child_ignores_hardware_breakpoints()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let mut d = t.launch_with_args(&fixture, &["fork"]);
        let hit_me = function_address(&mut d, &fixture, "hit_me");
        d.set_hardware_breakpoint(BreakpointLocation::Address(hit_me), None)
            .expect("hardware breakpoint");
        expect_only_the_parent_stops(&mut d, "hit_me: child", "child status: exit status: 7");
    });
}

/// The child keeps the traps it was forked with, even one deleted in the parent since. It is
/// let go while the parent is stopped, without starting the parent.
#[test]
fn a_child_runs_on_from_a_deleted_breakpoint_while_the_parent_is_stopped()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let control = ControlDir::new();
        let gate = control.path().join("gate");
        let mut d = t.launch_with_args(&fixture, &["fork-gated", gate.to_str().expect("a UTF-8 path")]);
        let hit_me = function_address(&mut d, &fixture, "hit_me");
        let id = d.set_breakpoint(BreakpointLocation::Address(hit_me)).expect("breakpoint");
        d.resume().expect("resume");
        assert!(d.wait_for_stdout("forked", STOP_TIMEOUT), "stdout: {}", d.stdout());

        d.interrupt().expect("interrupt");
        assert!(matches!(next_stop(&mut d), StopEvent::Interrupted { .. }));
        d.delete_breakpoint(id).expect("delete");
        control.release("gate");
        assert!(
            d.wait_for_stdout("hit_me: child", STOP_TIMEOUT),
            "the child did not run on, stdout: {}",
            d.stdout()
        );
        assert_eq!(d.wait(Some(Duration::from_millis(100))).expect("wait"), None);
        assert!(!d.stdout().contains("child status"), "the parent ran while stopped");

        d.resume().expect("resume");
        assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
        assert!(
            d.wait_for_stdout("child status: exit status: 7", STOP_TIMEOUT),
            "stdout: {}",
            d.stdout()
        );
    });
}

/// `next` over a `fork` plants a trap on the line after it, which the child reaches too.
#[test]
fn stepping_over_a_fork_stays_in_the_parent()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        // The child ends only after the step: the parent's SIGCHLD would interrupt it.
        let control = ControlDir::new();
        let gate = control.path().join("gate");
        let mut d = t.launch_with_args(&fixture, &["fork-gated", gate.to_str().expect("a UTF-8 path")]);
        d.run_to_marker(&fixture, "call_fork");
        d.step_over().expect("next");
        let stop = next_stop(&mut d);
        assert!(matches!(stop, StopEvent::SingleStep { .. }), "got {stop:?}");
        let pc = d.read_registers().expect("registers").pc;
        assert_eq!(
            d.source_position(pc).expect("position").line,
            Some(fixture.marker_line("after_fork"))
        );

        control.release("gate");
        d.resume().expect("resume");
        assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
        for expected in ["hit_me: child", "child status: exit status: 7", "hit_me: parent"] {
            assert!(d.wait_for_stdout(expected, STOP_TIMEOUT), "stdout: {}", d.stdout());
        }
    });
}

/// The traps that hold new threads during a one-thread resume are the backend's own. A
/// thread the child starts passes them.
#[test]
fn a_thread_started_by_the_child_is_not_held()
{
    harness::run(|t| {
        let fixture = fixture!("child_process");
        let mut d = t.launch_with_args(&fixture, &["fork-thread"]);
        d.run_to_marker(&fixture, "call_fork");
        let main = d.selected_thread().expect("a selected thread");
        d.backend_mut()
            .resume(&ResumeRequest::all(ThreadAction::Suspend).with_thread(main, ThreadAction::Continue))
            .expect("resume one thread");
        let stop = d.backend_mut().wait(Some(STOP_TIMEOUT)).expect("wait");
        assert!(
            matches!(stop, Some(StopEvent::Signal { signal: SIGCHLD, thread }) if thread == main),
            "expected the end of the child, got {stop:?}, stdout: {}",
            d.stdout()
        );
        d.backend_mut().resume(&ResumeRequest::continue_all()).expect("resume");
        let end = d.backend_mut().wait(Some(STOP_TIMEOUT)).expect("wait");
        assert_eq!(end, Some(StopEvent::Exited { code: 0 }));
        for expected in ["hit_me: child thread", "child status: exit status: 7"] {
            assert!(d.wait_for_stdout(expected, STOP_TIMEOUT), "stdout: {}", d.stdout());
        }
    });
}
