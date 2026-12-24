//! Stray steps (#1361): single-step exceptions of a thread no resume asked to step.
//!
//! Before #1430, a CPU could keep a cleared step bit loaded while a watchpoint was set, and
//! the completed step trapped again after the thread had run on, at any pc. The backend
//! still resumes past such a step, so these tests set the step bit behind its back: the
//! exception is real, only its cause is forced. The threads of `hot_loop` never sleep or
//! exit, so the bit always traps.

use std::time::{Duration, Instant};

use ferros_core::{ResumeRequest, StopEvent, ThreadAction, ThreadId};
use ferros_macos::{MacOSBackend, diagnostics};
use ferros_tests::symbols::function_address;
use ferros_tests::{fixture, harness};

use super::helpers::*;

/// How long a test watches for a stop that must not come.
const NO_STOP: Duration = Duration::from_millis(100);

fn wait_until(what: &str, mut done: impl FnMut() -> bool)
{
    let deadline = Instant::now() + STOP_TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The kernel clears the step bit when it raises the exception.
fn step_was_raised(thread: ThreadId) -> bool
{
    !diagnostics::single_step_enabled(thread).expect("MDSCR_EL1.SS")
}

/// The thread was never asked to step, and runs far from any earlier stop.
#[test]
fn stray_step_of_a_continued_thread_is_not_a_stop()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let mut d = t.launch_with_args(&fixture, &["1"]);
        let thread = backend(&mut d).threads().expect("threads")[0];
        backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
        for round in 0..3 {
            diagnostics::raise_stray_step(thread).expect("raise a stray step");
            wait_until("the stray step", || {
                let event = backend(&mut d).wait(Some(Duration::from_millis(5))).expect("wait");
                assert_eq!(event, None, "round {round}");
                step_was_raised(thread)
            });
            assert_eq!(backend(&mut d).wait(Some(NO_STOP)).expect("wait"), None, "round {round}");
        }
        backend(&mut d).interrupt().expect("interrupt");
        assert_eq!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
            Some(StopEvent::Interrupted { thread: None })
        );
    });
}

/// An interrupt that finds the stray step's exception pending counts on it as its stop,
/// so dropping that step must still stop the target.
#[test]
fn interrupt_that_meets_a_stray_step_still_stops()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let mut d = t.launch_with_backend(&fixture, &["1"], debugger);
        let thread = backend(&mut d).threads().expect("threads")[0];
        backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
        diagnostics::raise_stray_step(thread).expect("raise a stray step");
        wait_until("the stray step", || faults.has_pending_stop());
        backend(&mut d).interrupt().expect("interrupt");
        assert_eq!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
            Some(StopEvent::Interrupted { thread: None })
        );
        assert_eq!(backend(&mut d).wait(Some(Duration::ZERO)).expect("drain"), None);
        backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
        assert_eq!(backend(&mut d).wait(Some(NO_STOP)).expect("wait"), None);
        backend(&mut d).interrupt().expect("interrupt");
        assert_eq!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
            Some(StopEvent::Interrupted { thread: None })
        );
    });
}

/// Two stray steps in one batch: passing the first must not leave the target stopped at
/// the second, where the caller would wait for it, and interrupt it, in vain.
#[test]
fn two_stray_steps_in_one_batch_leave_the_target_running()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let mut d = t.launch_with_backend(&fixture, &["2"], debugger);
        let spin = function_address(&mut d, &fixture, "spin_site");
        let original = plant_trap(&mut d, spin);
        let (first, second) = run_to_both_workers(&mut d, spin);
        backend(&mut d).write_memory(spin, &original).expect("restore");

        backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
        faults.pause_next_stop_publication();
        diagnostics::raise_stray_step(first).expect("raise a stray step");
        wait_until("the first stray step", || faults.stop_publication_is_paused());
        diagnostics::raise_stray_step(second).expect("raise a stray step");
        wait_until("the second stray step", || step_was_raised(second));
        faults.release_stop_publication();
        wait_until("the batch", || faults.has_pending_stop());

        assert_eq!(backend(&mut d).wait(Some(NO_STOP)).expect("wait"), None);
        backend(&mut d).interrupt().expect("interrupt");
        assert_eq!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
            Some(StopEvent::Interrupted { thread: None })
        );
    });
}

/// A stray step published while the target is stopped, before the next resume or between
/// its two checks for pending stops, must not refuse that resume: `wait` would never
/// return the stop the refusal promises.
#[test]
fn stray_step_published_while_stopped_does_not_refuse_the_resume()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let mut d = t.launch_with_backend(&fixture, &["1"], debugger);
        let thread = backend(&mut d).threads().expect("threads")[0];
        for during_resume in [false, true] {
            backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
            faults.pause_next_stop_publication();
            diagnostics::raise_stray_step(thread).expect("raise a stray step");
            wait_until("the stray step", || faults.stop_publication_is_paused());
            backend(&mut d).interrupt().expect("interrupt");
            assert_eq!(
                backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
                Some(StopEvent::Interrupted { thread: None })
            );
            if during_resume {
                faults.publish_paused_stop_during_next_resume();
            } else {
                faults.release_stop_publication();
                wait_until("the publication", || faults.has_pending_stop());
            }
            assert_eq!(
                backend(&mut d).resume(&ResumeRequest::continue_all()),
                Ok(()),
                "during the resume: {during_resume}"
            );
            assert_eq!(backend(&mut d).wait(Some(NO_STOP)).expect("wait"), None);
            backend(&mut d).interrupt().expect("interrupt");
            assert_eq!(
                backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
                Some(StopEvent::Interrupted { thread: None })
            );
        }
    });
}

/// Publication of the requested step is held until another thread's stray step waits on
/// the exception port, so both are published as one batch, the requested one first.
#[test]
fn stray_step_batched_behind_a_requested_step_is_dropped()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let mut d = t.launch_with_backend(&fixture, &["2"], debugger);
        let spin = function_address(&mut d, &fixture, "spin_site");
        let original = plant_trap(&mut d, spin);
        let (stepped, other) = run_to_both_workers(&mut d, spin);
        backend(&mut d).write_memory(spin, &original).expect("restore");

        faults.pause_next_stop_publication();
        backend(&mut d)
            .resume(&ResumeRequest::continue_all().with_thread(stepped, ThreadAction::Step))
            .expect("step one thread, continue the other");
        wait_until("the requested step", || faults.stop_publication_is_paused());
        diagnostics::raise_stray_step(other).expect("raise a stray step");
        wait_until("the stray step", || step_was_raised(other));
        faults.release_stop_publication();

        assert_eq!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("requested step"),
            Some(StopEvent::SingleStep { thread: stepped })
        );
        assert_eq!(backend(&mut d).pending_stops().expect("pending stops"), []);
        assert_eq!(backend(&mut d).wait(Some(NO_STOP)).expect("drain"), None);
        backend(&mut d).resume(&ResumeRequest::continue_all()).expect("continue");
        assert_eq!(backend(&mut d).wait(Some(NO_STOP)).expect("wait"), None);
        backend(&mut d).interrupt().expect("interrupt");
        assert_eq!(
            backend(&mut d).wait(Some(STOP_TIMEOUT)).expect("stop"),
            Some(StopEvent::Interrupted { thread: None })
        );
    });
}
