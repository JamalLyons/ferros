//! Conditional breakpoints: hit-count conditions with silent auto-resume (issue #593).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, Evaluation, ResumeMode, Target};
use ferros_core::values::Path;
use ferros_core::{BreakpointLocation, HitCondition, LaunchSpec, StopEvent};
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};

/// Upper bound on waiting for a stop or exit from `loop_counter`.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

fn run_with_cli<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

fn next_event(controller: &Controller) -> ControllerEvent
{
    controller
        .next_event(Some(STOP_TIMEOUT))
        .expect("controller alive")
        .expect("expected controller event")
}

fn expect_continued(controller: &Controller)
{
    let event = next_event(controller);
    assert!(
        matches!(event, ControllerEvent::Continued { .. }),
        "expected Continued, got {event:?}"
    );
}

fn expect_breakpoint_stop(controller: &Controller) -> StopEvent
{
    let event = next_event(controller);
    let ControllerEvent::Stopped(stop) = event else {
        panic!("expected Stopped(Breakpoint), got {event:?}");
    };
    assert!(
        matches!(stop, StopEvent::Breakpoint { .. }),
        "expected Breakpoint stop, got {stop:?}"
    );
    stop
}

fn expect_exited(controller: &Controller)
{
    let event = next_event(controller);
    assert!(
        matches!(event, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
        "expected Exited(0), got {event:?}"
    );
}

fn read_counter(controller: &Controller) -> String
{
    match controller.evaluate(Path::parse("counter").expect("path")).expect("evaluate") {
        Evaluation::Value(value) => value.text,
        other => panic!("expected counter value, got {other:?}"),
    }
}

/// In `loop_counter`, a breakpoint with `== 5` stops once at the 5th iteration, reports
/// `hits=5`, emits no Continued/Stopped pair for swallowed hits, and lets the rest of
/// the loop finish cleanly.
#[test]
fn hit_condition_equal_stops_once_at_fifth_iteration_without_extra_events()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let line = fixture.marker_line("loop_progress");
        let controller = Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default());
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("10").arg(tag.as_str())))
            .expect("launch");

        let bp = controller
            .set_breakpoint_with_condition(
                BreakpointLocation::Line {
                    file: "loop_counter.rs".into(),
                    line,
                },
                Some(HitCondition::Equal(5)),
            )
            .expect("set conditional breakpoint");
        assert_eq!(bp.hit_condition, Some(HitCondition::Equal(5)));

        controller.resume(ResumeMode::Continue).expect("resume");
        expect_continued(&controller);
        let stop = expect_breakpoint_stop(&controller);

        let details = controller.stop_details(stop).expect("stop details");
        assert_eq!(details.breakpoint.expect("breakpoint hit").id, bp.id);
        // `loop_progress` runs once per iteration right after `counter = tick(counter)`.
        assert_eq!(read_counter(&controller), "5");

        let list = controller.breakpoints().expect("breakpoints");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].hit_count, 5);
        assert_eq!(list[0].hit_condition, Some(HitCondition::Equal(5)));

        // Hits 6..=10 are swallowed; the next events are Continued then Exited(0).
        controller.resume(ResumeMode::Continue).expect("resume to exit");
        expect_continued(&controller);
        expect_exited(&controller);

        let list = controller.breakpoints().expect("breakpoints after exit");
        assert_eq!(list[0].hit_count, 10);
    });
}

/// `% 3` stops on hits 3, 6, 9 and swallows every other hit without extra events.
#[test]
fn hit_condition_multiple_stops_on_3_6_9()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let line = fixture.marker_line("loop_progress");
        let controller = Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default());
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("10").arg(tag.as_str())))
            .expect("launch");

        let bp = controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "loop_counter.rs".into(),
                line,
            })
            .expect("set breakpoint");
        let updated = controller
            .set_breakpoint_hit_condition(bp.id, Some(HitCondition::Multiple(3)))
            .expect("set hit condition");
        assert_eq!(updated.hit_condition, Some(HitCondition::Multiple(3)));

        for expected in [3u64, 6, 9] {
            controller.resume(ResumeMode::Continue).expect("resume");
            expect_continued(&controller);
            let stop = expect_breakpoint_stop(&controller);
            let details = controller.stop_details(stop).expect("stop details");
            assert_eq!(details.breakpoint.expect("breakpoint hit").id, bp.id);
            assert_eq!(read_counter(&controller), expected.to_string());
            let list = controller.breakpoints().expect("breakpoints");
            assert_eq!(list[0].hit_count, expected);
        }

        controller.resume(ResumeMode::Continue).expect("resume to exit");
        expect_continued(&controller);
        expect_exited(&controller);
        assert_eq!(controller.breakpoints().expect("breakpoints")[0].hit_count, 10);
    });
}

/// `>= 4` swallows hits 1..=3 and stops on hits 4, 5, 6.
#[test]
fn hit_condition_greater_or_equal_stops_from_threshold()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let line = fixture.marker_line("loop_progress");
        let controller = Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default());
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("6").arg(tag.as_str())))
            .expect("launch");

        let bp = controller
            .set_breakpoint_with_condition(
                BreakpointLocation::Line {
                    file: "loop_counter.rs".into(),
                    line,
                },
                Some(HitCondition::GreaterOrEqual(4)),
            )
            .expect("set conditional breakpoint");

        for expected_hits in [4, 5, 6] {
            controller.resume(ResumeMode::Continue).expect("resume");
            expect_continued(&controller);
            let stop = expect_breakpoint_stop(&controller);
            let details = controller.stop_details(stop).expect("stop details");
            assert_eq!(details.breakpoint.expect("breakpoint hit").id, bp.id);
            assert_eq!(controller.breakpoints().expect("breakpoints")[0].hit_count, expected_hits);
        }

        controller.resume(ResumeMode::Continue).expect("resume to exit");
        expect_continued(&controller);
        expect_exited(&controller);
    });
}

/// A second breakpoint hit while a non-matching conditional breakpoint auto-resumes is
/// still reported, with no Continued/Stopped pair emitted for the swallowed hit.
#[test]
fn second_breakpoint_hit_while_non_matching_hit_auto_resumes_is_reported()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let loop_line = fixture.marker_line("loop_call");
        let tick_line = fixture.marker_line("tick_body");
        let controller = Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default());
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("5").arg(tag.as_str())))
            .expect("launch");

        let conditional = controller
            .set_breakpoint_with_condition(
                BreakpointLocation::Line {
                    file: "loop_counter.rs".into(),
                    line: loop_line,
                },
                Some(HitCondition::Equal(5)),
            )
            .expect("set conditional breakpoint");
        let unconditional = controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "loop_counter.rs".into(),
                line: tick_line,
            })
            .expect("set unconditional breakpoint");

        controller.resume(ResumeMode::Continue).expect("resume");
        expect_continued(&controller);
        let stop = expect_breakpoint_stop(&controller);
        let details = controller.stop_details(stop).expect("stop details");
        assert_eq!(
            details.breakpoint.expect("breakpoint hit").id,
            unconditional.id,
            "the second breakpoint is reported after the first auto-resumed"
        );

        let list = controller.breakpoints().expect("breakpoints");
        let first = list.iter().find(|bp| bp.id == conditional.id).expect("bp 1");
        let second = list.iter().find(|bp| bp.id == unconditional.id).expect("bp 2");
        assert_eq!(first.hit_count, 1, "swallowed hit was still counted");
        assert_eq!(second.hit_count, 1, "second breakpoint was hit once");
    });
}

/// REPL `condition <id> hit == 5` and `breakpoints` listing on `loop_counter`.
#[test]
fn repl_condition_command_and_breakpoints_listing()
{
    run_with_cli(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let line = fixture.marker_line("loop_progress");
        let break_cmd = format!("break loop_counter.rs:{line}");
        let commands = vec![
            break_cmd.as_str(),
            "condition 1 hit == 5",
            "continue",
            "breakpoints",
            "print counter",
            "continue",
        ];
        let run = transcript::launch_batch(&tag, &fixture, &["10"], &commands);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        assert!(
            run.stdout.contains("breakpoint 1 hit condition: == 5"),
            "stdout:\n{}",
            run.stdout
        );
        assert_eq!(
            run.stdout.matches("stopped: breakpoint 1").count(),
            1,
            "should stop exactly once:\n{}",
            run.stdout
        );
        assert!(
            run.stdout.contains("enabled hits=5 if hits == 5"),
            "breakpoints listing should show hits=5 and condition:\n{}",
            run.stdout
        );
        assert!(
            run.stdout.contains("counter: u64 = 5"),
            "5th iteration counter should be 5:\n{}",
            run.stdout
        );
    });
}
