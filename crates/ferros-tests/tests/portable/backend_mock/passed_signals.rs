//! Signals passed on without a stop (issue #1391): which resumes the engine asks for.

use std::time::Duration;

use ferros_core::backend::mock::{MockBackend, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::Address;
use ferros_core::{DebuggerError, Session, SessionState};

use crate::backend_mock::helpers::*;

const CHILD: i32 = 20;
const WINDOW: i32 = 28;

fn signal(signal: i32) -> StopEvent
{
    StopEvent::Signal { thread: THREAD, signal }
}

fn launched(mock: &MockBackend) -> Session
{
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.set_signal_pass(CHILD, true);
    session.set_signal_pass(WINDOW, true);
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let _ = mock.take_calls();
    session
}

fn two_threads() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(0x1_0000_0000);
    MockBackend::new()
        .with_thread(THREAD, registers.clone())
        .with_thread(SIGNAL_THREAD, registers)
        .with_region(Address::new(0x1_0000_0000), "r-x", vec![0x1F; 64])
}

/// The run goes on with the signal, once, even through a plain `resume`.
#[test]
fn a_continue_goes_on_and_delivers_the_signal_once()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)));
    mock.script(MockStop::new(signal(WINDOW)));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    session.resume().expect("resume");
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 0 }));
    let all = ResumeRequest::continue_all;
    assert_eq!(
        resumes(&mock),
        vec![all(), all().with_raised(THREAD, CHILD), all().with_raised(THREAD, WINDOW)]
    );
}

/// An instruction step is started again without the signals, which wait for the next
/// continue; both are then delivered to the one thread.
#[test]
fn an_instruction_step_goes_on_and_the_signals_wait()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)));
    mock.script(MockStop::new(signal(WINDOW)));
    mock.script(MockStop::new(signal(CHILD)));
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
    session.step_instruction(THREAD).expect("step");
    assert_eq!(
        session.wait(None).expect("wait"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    assert_eq!(resumes(&mock), vec![ResumeRequest::step(THREAD); 4]);

    session.resume().expect("resume");
    assert_eq!(
        resumes(&mock),
        vec![
            ResumeRequest::continue_all()
                .with_raised(THREAD, CHILD)
                .with_raised(THREAD, WINDOW)
        ]
    );
}

/// Another thread's stop reported with the signal is the caller's; the signal goes with the
/// next continue, and a queued one is not listed as a reason for the stop.
#[test]
fn a_stop_that_came_with_the_signal_is_reported()
{
    for signal_first in [true, false] {
        let mock = two_threads();
        let mut session = launched(&mock);
        let stop = StopEvent::Signal {
            thread: SIGNAL_THREAD,
            signal: 11,
        };
        let mut together = vec![MockStop::new(signal(CHILD)), MockStop::new(stop.clone())];
        if !signal_first {
            together.reverse();
        }
        mock.script_simultaneous(together);
        session.resume().expect("resume");
        assert_eq!(session.wait(None).expect("wait"), Some(stop.clone()));
        let reasons = session.thread_stop_reasons().expect("reasons");
        assert_eq!(reasons.iter().map(|reason| &reason.event).collect::<Vec<_>>(), [&stop]);
        let _ = mock.take_calls();
        session.resume_with_signal().expect("resume");
        assert_eq!(
            resumes(&mock),
            vec![
                ResumeRequest::continue_all()
                    .with_signal(SIGNAL_THREAD, 11)
                    .with_raised(THREAD, CHILD)
            ]
        );
    }
}

/// An interrupt the backend dropped because the signal's stop was queued still stops.
#[test]
fn an_interrupt_that_raced_a_passed_signal_is_reported()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)));
    mock.drop_interrupts();
    session.resume().expect("resume");
    session.interrupt().expect("interrupt");
    assert!(matches!(
        session.wait(None).expect("wait"),
        Some(StopEvent::Interrupted { .. })
    ));
    assert_eq!(session.state(), SessionState::Stopped);
}

/// A wait that ends by its timeout leaves the program running, not at the signal; a failed
/// restart is an error the next wait recovers from.
#[test]
fn a_timeout_and_a_failed_restart_leave_the_run_going()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)));
    session.resume().expect("resume");
    assert_eq!(session.wait(Some(Duration::from_millis(20))).expect("wait"), None);
    assert_eq!(resumes(&mock).len(), 2);

    mock.script(MockStop::new(signal(CHILD)));
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    mock.fail_next(MockCallKind::Resume, BackendError::Unsupported("refused".into()));
    assert!(matches!(
        session.wait(Some(Duration::from_millis(20))),
        Err(DebuggerError::Backend(BackendError::Unsupported(_)))
    ));
    assert_eq!(
        session.wait(Some(Duration::from_secs(1))).expect("wait"),
        Some(StopEvent::Exited { code: 3 })
    );
}

/// Turned off again, the signal is an ordinary held signal.
#[test]
fn a_signal_stops_again_when_passing_is_turned_off()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    session.set_signal_pass(CHILD, false);
    assert_eq!(session.passed_signals(), [WINDOW]);
    mock.script(MockStop::new(signal(CHILD)));
    session.resume().expect("resume");
    assert_eq!(session.wait(None).expect("wait"), Some(signal(CHILD)));
}

/// A signal's stop that comes after the stepped instruction ran completes the step: a
/// second step would run an instruction the caller never sees.
#[test]
fn a_signal_after_the_stepped_instruction_completes_the_step()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)).set_pc(THREAD, Address::new(0x1_0000_0004)));
    session.step_instruction(THREAD).expect("step");
    assert_eq!(
        session.wait(None).expect("wait"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    assert_eq!(resumes(&mock), vec![ResumeRequest::step(THREAD)]);
    session.resume().expect("resume");
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all().with_raised(THREAD, CHILD)]);
}

/// A wait without a timeout recovers from a failed restart too.
#[test]
fn an_unbounded_wait_retries_a_failed_restart()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)));
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    session.resume().expect("resume");
    mock.fail_next(MockCallKind::Resume, BackendError::Unsupported("refused".into()));
    assert!(session.wait(None).is_err());
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 3 }));
}

/// A held signal the resume forwards is not raised a second time on the same thread.
#[test]
fn a_forwarded_signal_is_not_raised_again()
{
    let mock = two_threads();
    let mut session = launched(&mock);
    mock.script(MockStop::new(signal(CHILD)));
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
    session.step_instruction(THREAD).expect("step");
    let _ = session.wait(None).expect("wait");
    session.set_signal_pass(CHILD, false);
    mock.script(MockStop::new(signal(CHILD)));
    session.step_instruction(THREAD).expect("step");
    assert_eq!(session.wait(None).expect("wait"), Some(signal(CHILD)));
    let _ = mock.take_calls();
    session.resume_with_signal().expect("resume");
    assert_eq!(resumes(&mock), vec![ResumeRequest::continue_all().with_signal(THREAD, CHILD)]);
}
