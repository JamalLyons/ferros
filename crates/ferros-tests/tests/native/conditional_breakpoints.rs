//! Conditional breakpoints: hit-count conditions with silent auto-resume (issue #593),
//! value conditions and logpoints (issue #594).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, Evaluation, ResumeMode, Target};
use ferros_core::values::{LogMessage, Path, ValueCondition};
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
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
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
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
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
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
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
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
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

// ---- Value conditions and logpoints (issue #594) ----

fn loop_progress(line: u32) -> BreakpointLocation
{
    BreakpointLocation::Line {
        file: "loop_counter.rs".into(),
        line,
    }
}

/// `if counter == 7` stops once, at the seventh iteration; every hit still counts and the
/// rest of the loop runs to the exit without another stop.
#[test]
fn value_condition_stops_once_when_it_holds()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("10").arg(tag.as_str())))
            .expect("launch");
        let bp = controller
            .set_conditional_breakpoint(
                loop_progress(fixture.marker_line("loop_progress")),
                None,
                Some(ValueCondition::parse("counter == 7").expect("condition")),
                None,
            )
            .expect("set conditional breakpoint");
        assert_eq!(
            bp.condition.as_ref().map(ToString::to_string).as_deref(),
            Some("counter == 7")
        );

        controller.resume(ResumeMode::Continue).expect("resume");
        expect_continued(&controller);
        let stop = expect_breakpoint_stop(&controller);
        let hit = controller.stop_details(stop).expect("stop details").breakpoint.expect("hit");
        assert_eq!(hit.id, bp.id);
        assert_eq!(hit.condition_error, None);
        assert_eq!(read_counter(&controller), "7");
        assert_eq!(controller.breakpoints().expect("breakpoints")[0].hit_count, 7);

        controller.resume(ResumeMode::Continue).expect("resume to exit");
        expect_continued(&controller);
        expect_exited(&controller);
        assert_eq!(controller.breakpoints().expect("breakpoints")[0].hit_count, 10);
    });
}

/// A logpoint publishes one rendered message per iteration, in order, and never stops.
#[test]
fn logpoint_logs_every_iteration_and_never_stops()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("5").arg(tag.as_str())))
            .expect("launch");
        let bp = controller
            .set_conditional_breakpoint(
                loop_progress(fixture.marker_line("loop_progress")),
                None,
                None,
                Some(LogMessage::parse("i={counter}").expect("message")),
            )
            .expect("set logpoint");

        controller.resume(ResumeMode::Continue).expect("resume");
        expect_continued(&controller);
        let mut logged = Vec::new();
        loop {
            match next_event(&controller) {
                ControllerEvent::Log(message) => {
                    assert_eq!(message.id, bp.id);
                    logged.push(message.text);
                }
                ControllerEvent::Exited(StopEvent::Exited { code: 0 }) => break,
                ControllerEvent::Output(_) => {}
                other => panic!("a logpoint must not stop the program: {other:?}"),
            }
        }
        let expected: Vec<String> = (1..=5).map(|i| format!("i={i}")).collect();
        assert_eq!(logged, expected);
        assert_eq!(controller.breakpoints().expect("breakpoints")[0].hit_count, 5);
    });
}

/// A condition on a variable whose value is unavailable at the stop (in the optimized
/// `inlined_calls`, `start` has an entry-value location there) stops instead of guessing,
/// and the stop says why, in text and in JSON.
#[test]
fn unevaluable_condition_stops_and_says_why()
{
    run_with_cli(|t| {
        let fixture = fixture!("inlined_calls");
        // Line after `after_call` is `caller`'s closing brace (epilogue), where `start`
        // has a `DW_OP_entry_value` location that cannot be evaluated.
        let line = fixture.marker_line("after_call") + 1;
        let condition = format!("break inlined_calls.rs:{line} if start == 4");
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &[&condition, "continue", "continue"]);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        assert_eq!(run.stdout.matches("stopped: breakpoint 1").count(), 1, "{}", run.stdout);
        let reason = run
            .stdout
            .lines()
            .find(|line| line.trim_start().starts_with("could not evaluate condition"))
            .unwrap_or_else(|| panic!("the stop names why the condition failed:\n{}", run.stdout));
        assert!(
            reason.trim() == "could not evaluate condition `start == 4`: `start`: unsupported DWARF location"
                || reason.contains("optimized out"),
            "{reason}"
        );

        let run = transcript::launch_batch_with(&t.tag(), &fixture, &["--json"], &[], &[&condition, "continue"], None);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let stop = run
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|value| value["type"] == "stop")
            .unwrap_or_else(|| panic!("no stop:\n{}", run.stdout));
        assert_eq!(stop["data"]["reason"], "breakpoint", "{stop}");
        assert_eq!(stop["data"]["breakpoint_id"], 1, "{stop}");
        assert!(
            stop["data"]["detail"]
                .as_str()
                .is_some_and(|detail| detail.starts_with("could not evaluate condition `start == 4`")),
            "{stop}"
        );
    });
}

/// A comparison with a value of an unsupported type, or a literal of the wrong kind, is an
/// evaluation error that stops with the reason.
#[test]
fn condition_type_mismatch_stops_with_reason()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("3").arg(tag.as_str())))
            .expect("launch");
        controller
            .set_conditional_breakpoint(
                loop_progress(fixture.marker_line("loop_progress")),
                None,
                Some(ValueCondition::parse("counter == true").expect("condition")),
                None,
            )
            .expect("set conditional breakpoint");
        controller.resume(ResumeMode::Continue).expect("resume");
        expect_continued(&controller);
        let stop = expect_breakpoint_stop(&controller);
        let reason = controller
            .stop_details(stop)
            .expect("stop details")
            .breakpoint
            .and_then(|hit| hit.condition_error)
            .expect("condition error");
        assert!(reason.contains("cannot compare u64 with a bool"), "{reason}");
    });
}

/// The REPL: `break <line> if counter == 7` stops once with counter 7, `break <line> log
/// "..."` prints one line per iteration and never stops, and `help break` documents the
/// grammar.
#[test]
fn repl_value_condition_logpoint_and_help()
{
    run_with_cli(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let line = fixture.marker_line("loop_progress");
        let condition = format!("break loop_counter.rs:{line} if counter == 7");
        let commands = vec![condition.as_str(), "continue", "print counter", "continue"];
        let run = transcript::launch_batch(&tag, &fixture, &["10"], &commands);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        assert_eq!(run.stdout.matches("stopped: breakpoint 1").count(), 1, "{}", run.stdout);
        assert!(run.stdout.contains("counter: u64 = 7"), "{}", run.stdout);
        assert!(run.stdout.contains("(if counter == 7)"), "{}", run.stdout);

        let logpoint = format!(r#"break loop_counter.rs:{line} log "i={{counter}}""#);
        let run = transcript::launch_batch(&t.tag(), &fixture, &["4"], &[&logpoint, "continue"]);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let all = format!("{}{}", run.stdout, run.stderr);
        let logs: Vec<&str> = all.lines().filter(|line| line.starts_with("log 1: ")).collect();
        let expected: Vec<String> = (1..=4).map(|i| format!("log 1: i={i}")).collect();
        assert_eq!(logs, expected, "{all}");
        assert!(!all.contains("stopped:"), "{all}");

        let run = transcript::launch_batch(&t.tag(), &fixture, &["1"], &["help break", "help condition"]);
        let needles = vec![
            "if <condition>",
            "log <message>",
            "== != < <= > >=",
            "{path}",
            "optimized-out",
            "clear if",
        ];
        for needle in needles {
            assert!(run.stdout.contains(needle), "help is missing `{needle}`:\n{}", run.stdout);
        }
    });
}

/// JSON mode: each logpoint hit is a `log` event.
#[test]
fn json_logpoint_events()
{
    run_with_cli(|t| {
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_progress");
        let logpoint = format!(r#"break loop_counter.rs:{line} log "c={{counter}}""#);
        let run = transcript::launch_batch_with(&t.tag(), &fixture, &["--json"], &["2"], &[&logpoint, "continue"], None);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let logs: Vec<serde_json::Value> = run
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["event"] == "log")
            .collect();
        let texts: Vec<&str> = logs.iter().filter_map(|value| value["data"]["text"].as_str()).collect();
        assert_eq!(texts, ["c=1", "c=2"], "{}", run.stdout);
        assert!(logs.iter().all(|value| value["data"]["breakpoint_id"] == 1));
    });
}

/// Issue #1279: a `collect` logpoint over a 500-iteration loop emits zero per-hit `log`
/// events and one `log_report` at exit with `hits: 500`, capped series, and the matching
/// `where` sample.
///
/// Each hit is two real stops, so 5,000 of them outlast [`transcript::COMMAND_TIMEOUT`] on a
/// loaded Mac. Every cap a report has is 32 entries; `ferros-core`'s unit tests of
/// `LogCollector` cover 5,000 hits, past the plain log queue's limit.
#[test]
fn logpoint_collect_500_iterations_yields_one_report_with_where_sample()
{
    run_with_cli(|t| {
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_progress");
        let cmd = format!("break loop_counter.rs:{line} log {{counter}} {{progress}} collect where counter == 314");
        let run = transcript::launch_batch_with(
            &t.tag(),
            &fixture,
            &["--json"],
            &["500", "--no-sleep"],
            &[&cmd, "continue"],
            None,
        );
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);

        let events: Vec<serde_json::Value> = run
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["kind"] == "event")
            .collect();

        let plain_logs: Vec<&serde_json::Value> = events.iter().filter(|e| e["event"] == "log").collect();
        assert!(
            plain_logs.is_empty(),
            "collect logpoint must not stream per-hit log events: {plain_logs:?}"
        );

        let reports: Vec<&serde_json::Value> = events.iter().filter(|e| e["event"] == "log_report").collect();
        assert_eq!(reports.len(), 1, "expected exactly one log_report:\n{}", run.stdout);
        let data = &reports[0]["data"];
        assert_eq!(data["breakpoint_id"], 1, "{data}");
        assert_eq!(data["hits"], 500, "{data}");

        let series = data["series"].as_array().expect("series array");
        assert_eq!(series.len(), 2, "{data}");
        assert_eq!(series[0]["path"], "counter");
        assert_eq!(series[0]["first"], "1");
        assert_eq!(series[0]["last"], "500");
        assert_eq!(series[0]["distinct"], 32);
        assert_eq!(series[0]["distinct_capped"], true);
        assert!(
            series[0].get("runs").is_none(),
            "high-cardinality runs omitted: {}",
            series[0]
        );

        assert_eq!(series[1]["path"], "progress");
        assert_eq!(series[1]["first"], "false");
        assert_eq!(series[1]["last"], "false");
        assert_eq!(series[1]["distinct"], 1);
        assert!(series[1].get("distinct_capped").is_none());
        assert_eq!(
            series[1]["runs"],
            serde_json::json!([{"value": "false", "count": 500}]),
            "{}",
            series[1]
        );

        let samples = data["samples"].as_array().expect("samples array");
        assert_eq!(samples.len(), 1, "{data}");
        assert_eq!(samples[0]["hit"], 314, "{data}");
        assert_eq!(samples[0]["text"], "314 false", "{data}");
        assert!(data.get("samples_dropped").is_none(), "{data}");
    });
}

/// REPL plain-text mode: `collect` prints one summary line and matching samples at exit,
/// and `breakpoints` shows `collect where ...`.
#[test]
fn repl_logpoint_collect_prints_summary_and_samples()
{
    run_with_cli(|t| {
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_progress");
        let cmd = format!("break loop_counter.rs:{line} log {{counter}} collect where counter == 3");
        let run = transcript::launch_batch(&t.tag(), &fixture, &["5", "--no-sleep"], &[&cmd, "breakpoints", "continue"]);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let all = format!("{}{}", run.stdout, run.stderr);
        assert!(
            all.contains("collect where counter == 3"),
            "breakpoints listing should show collect:\n{all}"
        );
        assert!(
            all.contains("log 1 summary: hits=5 counter=[1..5, distinct=5"),
            "summary line missing:\n{all}"
        );
        assert!(all.contains("sample #3: 3"), "matching sample missing:\n{all}");
        assert!(!all.contains("log 1: "), "plain per-hit log lines must not appear:\n{all}");
    });
}
