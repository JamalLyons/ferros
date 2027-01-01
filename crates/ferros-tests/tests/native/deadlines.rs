//! Runs with a deadline of real programs (issue #1530): each way to hang, programs that keep
//! stopping without the caller seeing it, and stops and exits at about the deadline.
//!
//! No test asks for a program to be stopped within a time, only that it is not stopped before
//! its deadline: a deadline that does not work fails as a hang.
#![cfg(target_os = "macos")]
#![allow(clippy::large_stack_arrays, reason = "short lists of cases")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferros_controller::{
    BreakpointSpec, Controller, ControllerEvent, ControllerOptions, Evaluation, ResumeMode, RunOutcome, Target, ThreadId,
};
use ferros_core::values::{LogMessage, Path, ValueCondition};
use ferros_core::{BreakpointLocation, ErrorCatchMode, HitCondition, LaunchSpec, StopEvent};
use ferros_tests::harness::{self, Tag, TestContext};
use ferros_tests::{Fixture, fixture, scratch};

/// The deadline of a program that hangs.
const SHORT: Duration = Duration::from_millis(100);
/// The deadline of a program that stops or ends by itself, and the limit of plain waits.
const LONG: Duration = Duration::from_secs(20);

/// The `hangs` fixture under a controller, stopped at its entry.
struct Hang
{
    controller: Controller,
    pid: u32,
    fixture: Fixture,
    /// The program ends once this file exists.
    gate: PathBuf,
    /// Kills what is left of the program when the test ends.
    tag: Tag,
}

impl Hang
{
    fn launch(t: &TestContext, how: &str) -> Self
    {
        let fixture = fixture!("hangs");
        let gate = scratch::unique_path("ferros-hangs", ".gate");
        t.remove_on_cleanup(&gate);
        let tag = t.tag();
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        let spec = LaunchSpec::new(fixture.path())
            .arg(how)
            .arg(gate.to_str().expect("a UTF-8 path"))
            .arg(tag.as_str());
        let pid = controller.start(Target::Launch(spec)).expect("launch");
        Self {
            controller,
            pid: pid.raw(),
            fixture,
            gate,
            tag,
        }
    }

    fn line(&self, marker: &str) -> BreakpointLocation
    {
        BreakpointLocation::Line {
            file: "hangs.rs".to_owned(),
            line: self.fixture.marker_line(marker),
        }
    }

    #[track_caller]
    fn run(&self, timeout: Duration) -> RunOutcome
    {
        self.controller
            .run_until_stop_or_deadline(ResumeMode::Continue, timeout)
            .expect("the run ends")
    }

    /// Run into the deadline, and check that it was not early.
    #[track_caller]
    fn time_out(&self)
    {
        let started = Instant::now();
        let outcome = self.run(SHORT);
        assert!(started.elapsed() >= SHORT, "stopped before the deadline: {outcome:?}");
        assert!(
            matches!(outcome, RunOutcome::TimedOut(StopEvent::Interrupted { .. })),
            "{outcome:?}"
        );
        assert!(!self.controller.status().expect("status").running);
    }

    /// The thread that is in `function`, if one is.
    fn thread_in(&self, function: &str) -> Option<ThreadId>
    {
        let (threads, _) = self.controller.threads().expect("threads");
        threads.into_iter().find(|&thread| {
            self.controller
                .stack_trace_for(thread, 32)
                .expect("a backtrace")
                .frames()
                .iter()
                .any(|frame| {
                    frame
                        .symbol
                        .as_ref()
                        .is_some_and(|symbol| symbol.to_string().contains(function))
                })
        })
    }

    /// Run into deadlines until a thread is in `function`: a busy machine can take longer
    /// than one to start the program.
    fn time_out_in(&self, function: &str) -> ThreadId
    {
        loop {
            self.time_out();
            if let Some(thread) = self.thread_in(function) {
                return thread;
            }
        }
    }

    /// Drop the controller, which ends the program. The tag must outlive the check: dropping
    /// it kills the program too.
    #[track_caller]
    fn drop_controller(self)
    {
        let Self {
            controller, pid, tag, ..
        } = self;
        drop(controller);
        assert!(harness::wait_until_gone(pid, LONG), "the program is left behind");
        drop(tag);
    }

    /// Let the program end by itself, without a deadline.
    #[track_caller]
    fn run_to_the_end(&self)
    {
        std::fs::write(&self.gate, "").expect("open the gate");
        let end = self.controller.continue_and_wait(Some(LONG)).expect("the program runs on");
        assert_eq!(end, Some(StopEvent::Exited { code: 0 }));
    }
}

fn assert_ends_and_runs_again(hang: &Hang)
{
    hang.run_to_the_end();
    hang.controller.relaunch().expect("relaunch");
    let outcome = hang.run(LONG);
    assert!(
        matches!(outcome, RunOutcome::Exited(StopEvent::Exited { code: 0 })),
        "{outcome:?}"
    );
}

#[test]
fn a_busy_loop_times_out_then_steps_and_runs_on()
{
    harness::run(|t| {
        let hang = Hang::launch(t, "loop");
        let thread = hang.time_out_in("hangs::spin");
        // Nothing of the deadline is left to stop a later step.
        for _ in 0..3 {
            let step = ResumeMode::StepInstruction(thread);
            let stepped = hang.controller.resume_and_wait(step, Some(LONG)).expect("step");
            assert_eq!(stepped, Some(StopEvent::SingleStep { thread }));
        }
        assert_ends_and_runs_again(&hang);
    });
}

#[test]
fn a_blocking_system_call_times_out_and_goes_on_afterwards()
{
    harness::run(|t| {
        let hang = Hang::launch(t, "read");
        hang.time_out_in("read_exact");
        // Interrupted twice in the same call, which then still gets its byte.
        hang.time_out();
        assert_ends_and_runs_again(&hang);
    });
}

#[test]
fn a_deadlock_times_out_with_both_threads_at_their_locks()
{
    harness::run(|t| {
        let hang = Hang::launch(t, "deadlock");
        let waits_at = |line: u32, thread: ThreadId| {
            let trace = hang.controller.stack_trace_for(thread, 32).expect("a backtrace");
            trace
                .frames()
                .iter()
                .any(|frame| frame.location.as_ref().is_some_and(|at| at.line == Some(line)))
        };
        loop {
            hang.time_out();
            let (threads, _) = hang.controller.threads().expect("threads");
            let waiting = ["first_waits", "second_waits"].map(|marker| {
                let line = hang.fixture.marker_line(marker);
                threads.iter().copied().find(|&thread| waits_at(line, thread))
            });
            // Until both are there, it has not deadlocked yet.
            if let [Some(first), Some(second)] = waiting {
                assert_ne!(first, second);
                break;
            }
        }
        hang.drop_controller();
    });
}

#[test]
fn hits_that_do_not_stop_do_not_hold_off_the_deadline()
{
    harness::run(|t| {
        let hang = Hang::launch(t, "calls");
        let mut at = BreakpointSpec::new(hang.line("in_tick"));
        at.log_message = Some(LogMessage::parse("round {round}").expect("message"));
        let mut never = BreakpointSpec::new(hang.line("in_tick"));
        never.condition = Some(ValueCondition::parse("round == 0").expect("condition"));
        let mut ignored = BreakpointSpec::new(hang.line("in_tick"));
        ignored.hit_condition = Some(HitCondition::Equal(u64::MAX));
        for spec in [at, never, ignored] {
            let logs = spec.log_message.is_some();
            let id = hang.controller.set_breakpoint_from_spec(spec).expect("set").id;
            let hits = || {
                let breakpoints = hang.controller.breakpoints().expect("breakpoints");
                breakpoints.iter().find(|found| found.id == id).expect("it is set").hit_count
            };
            // Until the program got as far as its loop.
            while hits() < 2 {
                hang.controller
                    .resume_with_deadline(ResumeMode::Continue, SHORT)
                    .expect("resume with a deadline");
                let mut logged = 0;
                loop {
                    match hang.controller.next_event(Some(LONG)).expect("controller alive") {
                        Some(ControllerEvent::Log(_)) => logged += 1,
                        Some(ControllerEvent::Continued { .. }) => {}
                        Some(ControllerEvent::TimedOut(_)) => break,
                        other => panic!("{other:?}"),
                    }
                }
                assert!(logs || logged == 0, "only the logpoint logs");
            }
            hang.controller.delete_breakpoint(id).expect("delete");
        }
        assert_ends_and_runs_again(&hang);
    });
}

#[test]
fn passed_signals_and_recorded_errors_do_not_hold_off_the_deadline()
{
    harness::run(|t| {
        let hang = Hang::launch(t, "signals");
        hang.time_out_in("raise");
        assert_ends_and_runs_again(&hang);

        let hang = Hang::launch(t, "errors");
        hang.controller
            .set_error_catch(ErrorCatchMode::Record)
            .expect("record errors");
        let recorded = || hang.controller.error_catch_status().expect("status").recorded;
        while recorded() == 0 {
            hang.time_out();
        }
        // Each round's error is one of its own, read while the program is stopped at a deadline.
        let (total, chains) = hang.controller.error_chains(0, 1).expect("chains");
        assert!(total > 0);
        let line = hang.fixture.marker_line("passes_on");
        assert_eq!(chains[0].frames[0].position.line, Some(line), "{chains:#?}");
        assert_ends_and_runs_again(&hang);
    });
}

/// The program calls `tick` with 1, 2, 3 and so on. Whatever a deadline does between two
/// calls, each one is reported, once, and as a breakpoint.
#[test]
fn no_breakpoint_hit_is_lost_or_called_a_timeout_near_the_deadline()
{
    const HITS: u64 = 150;
    harness::run(|t| {
        let hang = Hang::launch(t, "calls");
        hang.controller.set_breakpoint(hang.line("in_tick")).expect("set");
        let (mut seen, mut timed_out) = (0, 0);
        while seen < HITS {
            // From no time at all to more than a round takes.
            let outcome = hang.run(Duration::from_micros((seen + timed_out) % 40 * 25));
            match outcome {
                RunOutcome::TimedOut(StopEvent::Interrupted { .. }) => timed_out += 1,
                RunOutcome::Stopped(StopEvent::Breakpoint { .. }) => {
                    seen += 1;
                    let Evaluation::Value(round) = hang
                        .controller
                        .evaluate(Path::parse("round").expect("a path"))
                        .expect("evaluate")
                    else {
                        panic!("no value for round");
                    };
                    assert_eq!(round.text, seen.to_string(), "after {timed_out} timeouts");
                }
                other => panic!("{other:?} after {seen} hits and {timed_out} timeouts"),
            }
        }
        eprintln!("{seen} hits, {timed_out} timeouts");
    });
}

/// The stops of a program up to its end, `first` being the deadline of its first run, without
/// those a deadline made, and how many it made.
fn stops_with_deadline(controller: &Controller, first: Duration) -> (Vec<String>, usize)
{
    let (mut stops, mut timed_out, mut timeout) = (Vec::new(), 0, first);
    loop {
        let outcome = controller
            .run_until_stop_or_deadline(ResumeMode::Continue, timeout)
            .expect("the run ends");
        timeout = LONG;
        match outcome {
            RunOutcome::TimedOut(StopEvent::Interrupted { .. }) => timed_out += 1,
            RunOutcome::Stopped(StopEvent::Breakpoint { .. }) => stops.push("breakpoint".to_owned()),
            RunOutcome::Stopped(StopEvent::Exec { .. }) => stops.push("exec".to_owned()),
            RunOutcome::Exited(end) => {
                stops.push(format!("{end:?}"));
                return (stops, timed_out);
            }
            other => panic!("{other:?} after {stops:?}, deadline {first:?}"),
        }
    }
}

/// Run `spec` many times, each with a deadline at another moment: every stop in `expected` is
/// reported as itself, in that run or in the next.
fn sweep_deadlines(t: &TestContext, spec: LaunchSpec, breakpoint: Option<&str>, expected: &[&str])
{
    let tag = t.tag();
    let controller =
        Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
    if let Some(function) = breakpoint {
        controller
            .set_breakpoint(BreakpointLocation::Function(function.to_owned()))
            .expect("set a pending breakpoint");
    }
    controller.start(Target::Launch(spec.arg(tag.as_str()))).expect("launch");
    let started = Instant::now();
    assert_eq!(stops_with_deadline(&controller, LONG).0, expected);
    let whole = started.elapsed();

    let mut timed_out = 0;
    for part in 0..20 {
        controller.relaunch().expect("relaunch");
        // Up to a little more than the whole program takes.
        let (stops, timeouts) = stops_with_deadline(&controller, whole * part / 16);
        assert_eq!(stops, expected, "deadline {part} of 16 of {whole:?}");
        timed_out += timeouts;
    }
    eprintln!("{expected:?} in {whole:?}: {timed_out} of 20 timed out");
}

#[test]
fn no_exit_is_lost_or_called_a_timeout_near_the_deadline()
{
    harness::run(|t| {
        let ends = LaunchSpec::new(fixture!("exit_code").path());
        sweep_deadlines(t, ends, None, &["Exited { code: 7 }"]);
    });
}

#[test]
fn no_new_program_is_lost_or_called_a_timeout_near_the_deadline()
{
    harness::run(|t| {
        let ends = fixture!("exit_code");
        let replaces = LaunchSpec::new(fixture!("exec_program").path())
            .arg("exec")
            .arg(ends.path().to_str().expect("a UTF-8 path"));
        sweep_deadlines(t, replaces, None, &["exec", "Exited { code: 7 }"]);
    });
}

#[test]
fn no_library_load_is_lost_or_called_a_timeout_near_the_deadline()
{
    harness::run(|t| {
        // The breakpoint is set once the library is loaded, in the middle of the run.
        let loads = LaunchSpec::new(fixture!("dlopen_lib").path());
        sweep_deadlines(t, loads, Some("dlopen_lib::loaded_fn"), &["breakpoint", "Exited { code: 0 }"]);
    });
}

#[test]
fn a_program_that_still_runs_under_a_deadline_is_gone_after_drop()
{
    harness::run(|t| {
        let hang = Hang::launch(t, "loop");
        hang.controller
            .resume_with_deadline(ResumeMode::Continue, LONG)
            .expect("resume with a deadline");
        hang.drop_controller();
    });
}
