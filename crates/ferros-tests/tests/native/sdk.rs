//! Integration tests for the `ferros-sdk` host-native facade crate (ADR 0002, #667).
//!
//! Exercises the single-call embedder flow against real fixture processes with no
//! `ferros-macos` or `ferros-core` imports: launch, set breakpoint, continue, step over,
//! inspect locals, and capture stdio.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_sdk::{
    BreakpointLocation, ControllerEvent, ControllerOptions, LaunchSpec, OutputStream, ResumeMode, RunOutcome, StopEvent,
    Target,
};
use ferros_tests::{fixture, harness};

const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn native_controller_launches_breaks_steps_and_prints_locals()
{
    harness::run(|t| {
        let fixture = fixture!("values_basic");
        let tag = t.tag();

        let controller = ferros_sdk::native().expect("ferros_sdk::native");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "values_basic.rs".into(),
                line: fixture.marker_line("callee_locals"),
            })
            .expect("set breakpoint");

        let breakpoint_stop = controller.continue_and_wait(Some(TIMEOUT)).expect("continue_and_wait");
        assert!(
            matches!(breakpoint_stop, Some(StopEvent::Breakpoint { .. })),
            "expected breakpoint stop, got {breakpoint_stop:?}"
        );

        let step_stop = controller.step_over_and_wait(Some(TIMEOUT)).expect("step_over_and_wait");
        assert!(
            matches!(step_stop, Some(StopEvent::SingleStep { .. })),
            "expected single-step stop, got {step_stop:?}"
        );

        let locals = controller.locals().expect("locals");
        let by_name = |name: &str| {
            locals
                .iter()
                .find(|local| local.name == name)
                .map(|local| local.text.as_str())
        };
        assert_eq!(by_name("int_arg"), Some("37"), "locals: {locals:?}");
        assert_eq!(by_name("int_local"), Some("-17"), "locals: {locals:?}");
        assert_eq!(by_name("bool_local"), Some("false"), "locals: {locals:?}");
    });
}

#[test]
fn a_program_that_hangs_is_stopped_at_its_deadline()
{
    harness::run(|t| {
        let fixture = fixture!("hangs");
        let tag = t.tag();
        let controller = ferros_sdk::native().expect("ferros_sdk::native");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("loop").arg(tag.as_str())))
            .expect("launch");
        let outcome = controller
            .run_until_stop_or_deadline(ResumeMode::Continue, Duration::from_millis(100))
            .expect("the run ends");
        assert!(
            matches!(outcome, RunOutcome::TimedOut(StopEvent::Interrupted { .. })),
            "{outcome:?}"
        );
        let (threads, _) = controller.threads().expect("threads of a stopped program");
        assert_eq!(threads.len(), 1);
    });
}

#[test]
fn native_capturing_captures_fixture_output()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let tag = t.tag();

        let controller = ferros_sdk::native_capturing(ControllerOptions::default()).expect("ferros_sdk::native_capturing");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller.resume(ResumeMode::Continue).expect("resume");

        let mut stdout = String::new();
        loop {
            match controller.next_event(Some(TIMEOUT)).expect("next_event") {
                Some(ControllerEvent::Output(output)) if output.stream == OutputStream::Stdout => {
                    stdout.push_str(&output.text);
                }
                Some(ControllerEvent::Output(_) | ControllerEvent::Continued { .. }) => {}
                Some(ControllerEvent::Exited(StopEvent::Exited { code: 0 })) => break,
                other => panic!("unexpected controller event: {other:?}"),
            }
        }
        assert!(
            stdout.contains("hello from ferros fixture"),
            "expected fixture greeting in captured stdout, got {stdout:?}"
        );
    });
}

#[test]
fn native_with_runs_fixture_with_custom_options()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let tag = t.tag();

        let options = ControllerOptions::default().wait_slice(Duration::from_millis(5));
        let controller = ferros_sdk::native_with(options).expect("ferros_sdk::native_with");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        let stop = controller.continue_and_wait(Some(TIMEOUT)).expect("continue_and_wait");
        assert_eq!(stop, Some(StopEvent::Exited { code: 0 }));
    });
}
