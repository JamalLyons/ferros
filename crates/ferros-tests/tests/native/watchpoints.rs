//! Hardware watchpoints (issue #873): a write to a watched local stops after the write
//! with the value before and after it, and asking for more watchpoints than the hardware
//! has is a clear error.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{
    Controller, ControllerEvent, ControllerOptions, DebuggerError, Evaluation, ResumeMode, StopDetails, Target,
};
use ferros_core::values::Path;
use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent, WatchAccess};
use ferros_tests::fixture::Fixture;
use ferros_tests::harness::{self, Tag, TestContext};
use ferros_tests::{fixture, transcript};

/// Upper bound on waiting for a stop or exit from `loop_counter`.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

fn next_event(controller: &Controller) -> ControllerEvent
{
    controller
        .next_event(Some(STOP_TIMEOUT))
        .expect("controller alive")
        .expect("expected controller event")
}

/// Resume and return the stop (or exit) that follows the `Continued` event.
fn resume(controller: &Controller) -> ControllerEvent
{
    controller.resume(ResumeMode::Continue).expect("resume");
    let event = next_event(controller);
    assert!(
        matches!(event, ControllerEvent::Continued { .. }),
        "expected Continued, got {event:?}"
    );
    next_event(controller)
}

fn read_counter(controller: &Controller) -> String
{
    match controller.evaluate(Path::parse("counter").expect("path")).expect("evaluate") {
        Evaluation::Value(value) => value.text,
        other => panic!("expected counter value, got {other:?}"),
    }
}

/// Launch `loop_counter` for `count` iterations and stop at `loop_progress` of the first,
/// after `counter` became 1. The breakpoint is deleted again. The program lives as long
/// as the returned tag.
fn stop_after_first_tick(t: &TestContext, fixture: &Fixture, count: &str) -> (Controller, Tag)
{
    let tag = t.tag();
    let controller =
        Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
    controller
        .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(count).arg(tag.as_str())))
        .expect("launch");
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Line {
            file: "loop_counter.rs".into(),
            line: fixture.marker_line("loop_progress"),
        })
        .expect("breakpoint");
    let event = resume(&controller);
    assert!(
        matches!(event, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
        "expected a breakpoint stop, got {event:?}"
    );
    controller.delete_breakpoint(breakpoint.id).expect("delete breakpoint");
    assert_eq!(read_counter(&controller), "1");
    (controller, tag)
}

fn expect_watchpoint_stop(controller: &Controller) -> StopDetails
{
    let event = resume(controller);
    let ControllerEvent::Stopped(stop @ StopEvent::Watchpoint { .. }) = event else {
        panic!("expected a watchpoint stop, got {event:?}");
    };
    controller.stop_details(stop).expect("stop details")
}

#[test]
fn write_to_a_watched_local_stops_with_old_and_new_values()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let (controller, _tag) = stop_after_first_tick(t, &fixture, "4");

        let watchpoint = controller
            .set_watchpoint(Path::parse("counter").expect("path"), WatchAccess::Write)
            .expect("watch counter");
        assert_eq!(watchpoint.expression, "counter");
        assert_eq!(watchpoint.len, 8, "{watchpoint:?}");
        assert_eq!(watchpoint.type_name.as_deref(), Some("u64"));
        assert_eq!(controller.watchpoints().expect("watchpoints"), vec![watchpoint.clone()]);

        // `counter = tick(counter)` of the second iteration: the stop comes after the
        // store, so the program already sees the new value.
        let details = expect_watchpoint_stop(&controller);
        let hit = details.watchpoint.expect("watchpoint hit");
        assert_eq!(hit.watchpoint.id, watchpoint.id);
        assert_eq!(hit.watchpoint.hit_count, 1);
        assert_eq!((hit.old.text.as_str(), hit.new.text.as_str()), ("1", "2"));
        assert!(
            details
                .position
                .function
                .as_deref()
                .is_some_and(|name| name.ends_with("main")),
            "stopped in {:?}",
            details.position
        );
        assert_eq!(read_counter(&controller), "2");

        // The step over the store left the watchpoint armed: the next write stops too.
        let hit = expect_watchpoint_stop(&controller).watchpoint.expect("second hit");
        assert_eq!(hit.watchpoint.hit_count, 2);
        assert_eq!((hit.old.text.as_str(), hit.new.text.as_str()), ("2", "3"));

        // Deleted, it stops nothing: the loop runs to the end.
        controller.delete_watchpoint(watchpoint.id).expect("delete watchpoint");
        assert_eq!(controller.watchpoints().expect("watchpoints"), Vec::new());
        let event = resume(&controller);
        assert!(
            matches!(event, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
            "expected Exited(0), got {event:?}"
        );
    });
}

#[test]
fn watching_more_values_than_hardware_slots_is_a_clear_error()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let (controller, _tag) = stop_after_first_tick(t, &fixture, "4");
        let path = Path::parse("counter").expect("path");

        let mut set = 0;
        let error = loop {
            match controller.set_watchpoint(path.clone(), WatchAccess::Write) {
                Ok(_) => set += 1,
                Err(error) => break error,
            }
            assert!(set <= 16, "the hardware has at most 16 watchpoints");
        };
        assert!(set > 0, "arm64 macOS has hardware watchpoints");
        let DebuggerError::ResourceExhausted(message) = &error else {
            panic!("expected ResourceExhausted, got {error:?}");
        };
        assert_eq!(
            message,
            &format!("all {set} hardware watchpoint slots are in use; delete a watchpoint before adding another")
        );
        assert_eq!(controller.watchpoints().expect("watchpoints").len(), set);

        // Deleting one frees its slot.
        let first = controller.watchpoints().expect("watchpoints")[0].id;
        controller.delete_watchpoint(first).expect("delete");
        controller
            .set_watchpoint(path, WatchAccess::Write)
            .expect("a freed slot takes a new watchpoint");
    });
}

/// `watch`, `watchpoints` and `unwatch` in the REPL, and the stop line with both values;
/// in JSON mode the stop carries them as `watchpoint`.
#[test]
fn repl_watch_reports_the_old_and_new_value()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let break_cmd = format!("break loop_counter.rs:{}", fixture.marker_line("loop_progress"));
        let commands = vec![
            break_cmd.as_str(),
            "continue",
            "delete 1",
            "watch counter",
            "continue",
            "watchpoints",
            "unwatch 1",
            "watchpoints",
            "continue",
        ];
        let run = transcript::launch_batch(&tag, &fixture, &["3"], &commands);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let out = &run.stdout;
        assert!(
            out.contains("watchpoint 1: counter (8 bytes at 0x") && out.contains(", write)"),
            "{out}"
        );
        assert!(
            out.contains("stopped: watchpoint 1: counter (thread ") && out.contains("  old = 1\n  new = 2\n"),
            "{out}"
        );
        assert!(
            out.contains("1 counter write 8 bytes at 0x") && out.contains(" hits=1\n"),
            "{out}"
        );
        assert!(
            out.contains("deleted watchpoint 1\n") && out.contains("no watchpoints\n"),
            "{out}"
        );
        assert!(out.contains("process exited with status 0"), "{out}");

        let commands = vec![break_cmd.as_str(), "continue", "delete 1", "watch counter", "continue"];
        let run = transcript::launch_batch_with(&tag, &fixture, &["--json"], &["3"], &commands, None);
        assert!(run.status.success(), "stderr:\n{}\nstdout:\n{}", run.stderr, run.stdout);
        let stop = run
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|value| value["type"] == "stop" && value["data"]["reason"] == "watchpoint")
            .unwrap_or_else(|| panic!("no watchpoint stop:\n{}", run.stdout));
        let hit = &stop["data"]["watchpoint"];
        assert_eq!(
            (hit["id"].as_u64(), hit["expression"].as_str()),
            (Some(1), Some("counter")),
            "{stop}"
        );
        assert_eq!((hit["old"].as_str(), hit["new"].as_str()), (Some("1"), Some("2")), "{stop}");
    });
}

/// Continues from a breakpoint while a watchpoint is set (#1009). Each continue steps over
/// the breakpoint, then lets the program run; with the watchpoint's debug state in use,
/// XNU sometimes raised that completed step again as soon as the program ran, and the
/// continue stopped as a `SingleStep` on the line it left. Many iterations make the
/// intermittent repeat all but certain without the backend's handling of it.
///
/// Nearly all of the test's time is the program's 10 ms sleep in each iteration. It is
/// needed until #1430 is fixed: without it the breakpoint itself is missed.
#[test]
fn continuing_from_a_breakpoint_with_a_watchpoint_set_never_stops_as_a_step()
{
    continue_with_a_watchpoint_set(&["100000"]);
}

/// The same in a loop that does not sleep (#1430): the step over the breakpoint sometimes
/// never traps, so the program runs on without its breakpoint, past the end of the loop.
#[test]
#[ignore = "#1430: a step over a breakpoint is lost while a watchpoint is set"]
fn a_breakpoint_in_a_tight_loop_is_hit_each_time_with_a_watchpoint_set()
{
    continue_with_a_watchpoint_set(&["100000", "--no-sleep"]);
}

/// Runs `loop_counter` with `args` to its breakpoint again and again, with a watchpoint set.
fn continue_with_a_watchpoint_set(args: &'static [&'static str])
{
    /// Continues checked; without the fix, one of them stopped as a step in every run tried.
    const CONTINUES: usize = 300;
    harness::run_with_timeout(Duration::from_secs(90), move |t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(
                LaunchSpec::new(fixture.path()).args(args.iter().copied()).arg(tag.as_str()),
            ))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "loop_counter.rs".into(),
                line: fixture.marker_line("loop_progress"),
            })
            .expect("breakpoint");
        let event = resume(&controller);
        assert!(
            matches!(event, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
            "expected a breakpoint stop, got {event:?}"
        );
        // `count` is never written: the watchpoint never stops, it only keeps the thread's
        // debug state in use.
        controller
            .set_watchpoint(Path::parse("count").expect("path"), WatchAccess::Write)
            .expect("watch count");
        for iteration in 0..CONTINUES {
            let event = resume(&controller);
            assert!(
                matches!(event, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
                "continue {iteration}: expected the breakpoint, got {event:?}"
            );
        }
    });
}
