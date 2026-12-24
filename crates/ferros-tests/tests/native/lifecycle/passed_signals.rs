//! Lifecycle tests: signals passed on without a stop (issue #1391).

use std::time::Duration;

use ferros_core::{Session, StopEvent};
use ferros_tests::{fixture, harness};

use super::{SIGUSR1, TIMEOUT, assert_reaped, signal};

const SIGCHLD: i32 = 20;

/// The source line the selected thread is stopped at.
fn line(session: &mut Session) -> Option<u32>
{
    session.stack_trace(1).expect("stack")[0]
        .location
        .as_ref()
        .and_then(|location| location.line)
}

/// One resume runs a program with three children, a SIGURG and a SIGWINCH to its exit.
#[test]
fn child_exit_does_not_stop_the_debugger()
{
    harness::run(|t| {
        let mut d = t.launch(&fixture!("child_processes"));
        d.resume().expect("resume");
        assert_eq!(d.wait(Some(TIMEOUT)).expect("wait"), Some(StopEvent::Exited { code: 0 }));
        assert!(d.wait_for_stdout("done", TIMEOUT));
    });
}

/// The program's own handlers get every signal, whether the front end forwards held
/// signals or not.
#[test]
fn passed_signals_reach_the_programs_handlers()
{
    harness::run(|t| {
        for forward in [false, true] {
            let mut d = t.launch_with_args(&fixture!("child_processes"), &["--count"]);
            if forward { d.resume_with_signal() } else { d.resume() }.expect("resume");
            assert_eq!(d.wait(Some(TIMEOUT)).expect("wait"), Some(StopEvent::Exited { code: 0 }));
            assert!(
                d.wait_for_stdout("handled: SIGCHLD 3, SIGURG 1, SIGWINCH 1", TIMEOUT),
                "forward {forward}: a signal was lost or repeated"
            );
        }
    });
}

/// `next` over a line that runs a child ends on the next line. A signal that arrives while
/// the thread is only stepped is delivered once it runs on, and does not end the step or
/// lead it into the handler.
#[test]
fn a_passed_signal_does_not_disturb_a_source_step()
{
    harness::run(|t| {
        let fixture = fixture!("child_processes");
        let mut d = t.launch_with_args_to_marker(&fixture, &["--count"], "spawn_child");
        d.step_over().expect("next over the child");
        let stop = d.wait(Some(TIMEOUT)).expect("wait");
        assert!(matches!(stop, Some(StopEvent::SingleStep { .. })), "{stop:?}");
        assert_eq!(line(&mut d), Some(fixture.marker_line("after_child")));

        // Sent while stopped: the step's first resume meets it.
        signal(d.pid().raw(), "-WINCH");
        d.step_over().expect("next over arithmetic");
        let stop = d.wait(Some(TIMEOUT)).expect("wait");
        assert!(matches!(stop, Some(StopEvent::SingleStep { .. })), "{stop:?}");
        assert_eq!(line(&mut d), Some(fixture.marker_line("arithmetic")));

        d.resume().expect("resume");
        assert_eq!(d.wait(Some(TIMEOUT)).expect("wait"), Some(StopEvent::Exited { code: 0 }));
        assert!(
            d.wait_for_stdout("handled: SIGCHLD 3, SIGURG 1, SIGWINCH 2", TIMEOUT),
            "a signal was lost or repeated"
        );
    });
}

/// The choice is per signal and may change at any stop.
#[test]
fn a_signal_can_be_made_to_stop_or_pass()
{
    harness::run(|t| {
        let mut d = t.launch(&fixture!("child_processes"));
        assert_eq!(d.passed_signals(), [16, SIGCHLD, 28]);
        d.set_signal_pass(SIGCHLD, false);
        d.resume().expect("resume");
        let stop = d.wait(Some(TIMEOUT)).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Signal { signal: SIGCHLD, .. })), "{stop:?}");
        d.set_signal_pass(SIGCHLD, true);
        d.resume_with_signal().expect("resume");
        assert_eq!(d.wait(Some(TIMEOUT)).expect("wait"), Some(StopEvent::Exited { code: 0 }));

        // Passing a fatal signal on ends the program: it is delivered, not dropped.
        let mut d = t.launch(&fixture!("loop_counter"));
        let pid = d.pid().raw();
        d.set_signal_pass(SIGUSR1, true);
        signal(pid, "-USR1");
        d.resume().expect("resume");
        assert_eq!(
            d.wait(Some(TIMEOUT)).expect("wait"),
            Some(StopEvent::Killed { signal: SIGUSR1 })
        );
        assert_reaped(pid);
    });
}

/// An interrupt still stops a program that gets passed signals all the time.
#[test]
fn an_interrupt_stops_a_program_under_a_stream_of_passed_signals()
{
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &["1000000"]);
        let pid = d.pid().raw();
        for _ in 0..10 {
            d.resume().expect("resume");
            signal(pid, "-WINCH");
            assert_eq!(d.wait(Some(Duration::from_millis(5))).expect("wait"), None);
            signal(pid, "-WINCH");
            d.interrupt().expect("interrupt");
            let stop = d.wait(Some(TIMEOUT)).expect("wait");
            assert!(matches!(stop, Some(StopEvent::Interrupted { .. })), "{stop:?}");
        }
        d.kill().expect("kill");
        assert_reaped(pid);
    });
}
