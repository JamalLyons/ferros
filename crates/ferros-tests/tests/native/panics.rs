//! Break on panic: engine, REPL, and JSON-lines integration tests (#591).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{BreakpointLocation, StopEvent};
use ferros_protocol::payloads::{Catch, ErrorCatch};
use ferros_protocol::{Message, ResponseData, StopReason};
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};

const TIMEOUT: Duration = Duration::from_secs(10);

fn run_with_cli<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// A1: With break-on-panic enabled, `panic!("boom {}", 7)` stops with `StopEvent::Panic`,
/// decodes `"boom 7"`, points `panic_origin` at the user's `file:line`, and includes the
/// user frame in `stack_trace`.
#[test]
fn formatted_panic_stops_with_message_and_user_frame()
{
    harness::run(|t| {
        let fixture = fixture!("panics");
        let expected_line = fixture.marker_line("formatted_panic");
        let mut d = t.launch_with_args(&fixture, &["--formatted"]);

        assert!(!d.break_on_panic(), "break-on-panic defaults to off");
        d.set_break_on_panic(true).expect("enable break_on_panic");
        assert!(d.break_on_panic());

        d.resume().expect("resume");
        let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("panic stop");
        let StopEvent::Panic { thread, message, .. } = stop else {
            panic!("expected StopEvent::Panic, got {stop:?}");
        };
        assert_eq!(message.as_deref(), Some("boom 7"));

        let (frame_index, origin) = d.panic_origin(thread).expect("panic_origin").expect("user origin frame");
        assert!(
            origin.function.as_deref().is_some_and(|f| f.contains("trigger_formatted")),
            "unexpected origin function: {origin:?}"
        );
        assert!(
            origin.file.as_deref().is_some_and(|f| f.ends_with("fixtures/panics.rs")),
            "unexpected origin file: {origin:?}"
        );
        assert_eq!(origin.line, Some(expected_line), "origin: {origin:?}");

        let frames = d.stack_trace(64).expect("stack_trace");
        assert!(
            frames.get(frame_index).is_some_and(|frame| {
                frame
                    .symbol
                    .as_ref()
                    .is_some_and(|sym| sym.display_name().contains("trigger_formatted"))
            }),
            "user frame missing at index {frame_index}: {frames:#?}"
        );
    });
}

/// A1 (payload variants): static `&str` panic, owned `String` `panic_any`, and non-string
/// `panic_any(u64)` fallback.
#[test]
fn static_owned_and_non_string_panic_payloads()
{
    harness::run(|t| {
        const CASES: &[(&str, Option<&str>, &str)] = &[
            ("--static", Some("plain panic"), "static_panic"),
            ("--owned", Some("owned message"), "owned_panic"),
            ("--non-string", None, "non_string_panic"),
        ];
        let fixture = fixture!("panics");
        for &(mode, expected_msg, marker) in CASES {
            let expected_line = fixture.marker_line(marker);
            let mut d = t.launch_with_args(&fixture, &[mode]);
            d.set_break_on_panic(true).expect("enable break_on_panic");
            d.resume().expect("resume");

            let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("panic stop");
            let StopEvent::Panic { thread, message, .. } = stop else {
                panic!("{mode}: expected StopEvent::Panic, got {stop:?}");
            };
            assert_eq!(message.as_deref(), expected_msg, "{mode}");

            let (_, origin) = d.panic_origin(thread).expect("panic_origin").expect("user origin frame");
            assert!(
                origin.file.as_deref().is_some_and(|f| f.ends_with("fixtures/panics.rs")),
                "{mode}: {origin:?}"
            );
            assert_eq!(origin.line, Some(expected_line), "{mode}: {origin:?}");
        }
    });
}

/// A2: A caught panic (`catch_unwind`) also stops when enabled, and continuing resumes
/// normally so the process prints its after-catch output and exits 0.
#[test]
fn caught_panic_stops_and_continues_to_normal_exit()
{
    harness::run(|t| {
        let fixture = fixture!("panics");
        let caught_line = fixture.marker_line("caught_panic");
        let mut d = t.launch_with_args(&fixture, &["--caught"]);

        d.set_break_on_panic(true).expect("enable break_on_panic");
        d.resume().expect("resume");

        let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("panic stop");
        let StopEvent::Panic { thread, message, .. } = stop else {
            panic!("expected StopEvent::Panic, got {stop:?}");
        };
        assert_eq!(message.as_deref(), Some("caught 7"));
        let (_, origin) = d.panic_origin(thread).expect("panic_origin").expect("user origin frame");
        assert_eq!(origin.line, Some(caught_line), "{origin:?}");

        // Continue past the caught panic: the process must resume, catch it, and exit 0.
        d.resume().expect("continue after caught panic");
        let end = d.wait(Some(TIMEOUT)).expect("wait exit").expect("exit event");
        assert_eq!(end, StopEvent::Exited { code: 0 }, "got {end:?}");
        assert!(
            d.wait_for_stdout("after catch: err=true", TIMEOUT),
            "stdout was: {:?}",
            d.stdout()
        );
    });
}

/// A2 (re-arming): Stepping over the first caught panic re-arms the panic trap so a
/// second panic in the same run also stops.
#[test]
fn caught_panic_rearms_for_subsequent_panics()
{
    harness::run(|t| {
        let fixture = fixture!("panics");
        let mut d = t.launch_with_args(&fixture, &["--caught-twice"]);
        d.set_break_on_panic(true).expect("enable break_on_panic");

        d.resume().expect("resume first");
        let first = d.wait(Some(TIMEOUT)).expect("wait first").expect("first stop");
        assert!(
            matches!(&first, StopEvent::Panic { message: Some(m), .. } if m == "first 1"),
            "got {first:?}"
        );

        d.resume().expect("resume second");
        let second = d.wait(Some(TIMEOUT)).expect("wait second").expect("second stop");
        assert!(
            matches!(&second, StopEvent::Panic { message: Some(m), .. } if m == "second 2"),
            "got {second:?}"
        );

        d.resume().expect("resume to exit");
        let end = d.wait(Some(TIMEOUT)).expect("wait exit").expect("exit");
        assert_eq!(end, StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("after both", TIMEOUT), "stdout: {:?}", d.stdout());
    });
}

/// Break-on-panic works after hitting a normal user breakpoint and stepping.
#[test]
fn panic_stops_after_user_breakpoint_and_step()
{
    harness::run(|t| {
        let fixture = fixture!("panics");
        let bp_line = fixture.marker_line("before_panic");
        let mut d = t.launch_with_args(&fixture, &["--after-breakpoint"]);

        let bp = d
            .set_breakpoint(BreakpointLocation::Line {
                file: "panics.rs".to_owned(),
                line: bp_line,
            })
            .expect("set_breakpoint");
        d.set_break_on_panic(true).expect("enable break_on_panic");

        d.resume().expect("resume to bp");
        let stop = d.wait(Some(TIMEOUT)).expect("wait bp").expect("bp stop");
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(d.breakpoint_hit().map(|hit| hit.id), Some(bp));

        d.step_over().expect("step_over");
        let stepped = d.wait(Some(TIMEOUT)).expect("wait step").expect("step stop");
        assert!(matches!(stepped, StopEvent::SingleStep { .. }), "got {stepped:?}");

        d.resume().expect("resume to panic");
        let panic_stop = d.wait(Some(TIMEOUT)).expect("wait panic").expect("panic stop");
        assert!(
            matches!(&panic_stop, StopEvent::Panic { message: Some(m), .. } if m == "boom 7"),
            "got {panic_stop:?}"
        );
    });
}

/// Stepping over (`next`) a function call that panics stops with `StopEvent::Panic`
/// when break-on-panic is enabled.
#[test]
fn step_over_panicking_call_stops_with_panic()
{
    harness::run(|t| {
        let fixture = fixture!("panics");
        let call_line = fixture.marker_line("call_formatted");
        let panic_line = fixture.marker_line("formatted_panic");
        let mut d = t.launch_with_args(&fixture, &["--after-breakpoint"]);

        d.set_breakpoint(BreakpointLocation::Line {
            file: "panics.rs".to_owned(),
            line: call_line,
        })
        .expect("set_breakpoint at call_formatted");
        d.set_break_on_panic(true).expect("enable break_on_panic");

        d.resume().expect("resume to call_formatted");
        let stop = d.wait(Some(TIMEOUT)).expect("wait bp").expect("bp stop");
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");

        d.step_over().expect("step_over panicking call");
        let panic_stop = d.wait(Some(TIMEOUT)).expect("wait panic").expect("panic stop");
        let StopEvent::Panic { thread, message, .. } = panic_stop else {
            panic!("expected StopEvent::Panic while stepping over panicking call, got {panic_stop:?}");
        };
        assert_eq!(message.as_deref(), Some("boom 7"));
        let (_, origin) = d.panic_origin(thread).expect("panic_origin").expect("user origin frame");
        assert_eq!(origin.line, Some(panic_line), "{origin:?}");
    });
}

/// A3: With break-on-panic off (default), caught and uncaught panics run straight to their
/// normal exit without stopping.
#[test]
fn default_off_runs_panics_without_stopping()
{
    harness::run(|t| {
        let fixture = fixture!("panics");

        // Caught panic runs to exit 0 with no panic stop.
        let mut caught = t.launch_with_args(&fixture, &["--caught"]);
        assert!(!caught.break_on_panic());
        caught.resume().expect("resume caught");
        let end = caught.wait(Some(TIMEOUT)).expect("wait caught").expect("exit");
        assert_eq!(end, StopEvent::Exited { code: 0 }, "got {end:?}");

        // Uncaught panic exits with Rust's standard panic status 101, no panic stop.
        let mut uncaught = t.launch_with_args(&fixture, &["--formatted"]);
        assert!(!uncaught.break_on_panic());
        uncaught.resume().expect("resume uncaught");
        let end = uncaught.wait(Some(TIMEOUT)).expect("wait uncaught").expect("exit");
        assert_eq!(end, StopEvent::Exited { code: 101 }, "got {end:?}");
    });
}

/// A3 (disarm): Enabling then disabling break-on-panic removes the trap so panics are no
/// longer intercepted.
#[test]
fn disabling_break_on_panic_restores_normal_run()
{
    harness::run(|t| {
        let fixture = fixture!("panics");
        let mut d = t.launch_with_args(&fixture, &["--caught"]);
        d.set_break_on_panic(true).expect("enable");
        assert!(d.break_on_panic());
        d.set_break_on_panic(false).expect("disable");
        assert!(!d.break_on_panic());

        d.resume().expect("resume");
        let end = d.wait(Some(TIMEOUT)).expect("wait").expect("exit");
        assert_eq!(end, StopEvent::Exited { code: 0 }, "got {end:?}");
    });
}

/// A1 + A2 + A3 through the real `ferros` REPL: `catch panic`, banner
/// `stopped: panic: boom 7 at ...panics.rs:<line>`, `bt` showing the user frame, and
/// `catch panic off`.
#[test]
fn repl_catch_panic_banner_backtrace_and_off()
{
    run_with_cli(|t| {
        const COMMANDS: &[&str] = &["catch", "catch panic", "continue", "bt", "locals", "quit"];
        let fixture = fixture!("panics");
        let line = fixture.marker_line("formatted_panic");

        let tag = t.tag();
        let out = transcript::launch_batch(&tag, &fixture, &["--formatted"], COMMANDS);
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        assert!(out.stdout.contains("catch panic: off\n"), "stdout:\n{}", out.stdout);
        assert!(out.stdout.contains("catch panic: on\n"), "stdout:\n{}", out.stdout);
        let expected_suffix = format!("fixtures/panics.rs:{line}");
        assert!(
            out.stdout
                .lines()
                .any(|l| { l.starts_with("stopped: panic: boom 7 at ") && l.contains(&expected_suffix) }),
            "missing panic banner in stdout:\n{}",
            out.stdout
        );
        assert!(
            out.stdout.contains("trigger_formatted"),
            "user frame missing from bt:\n{}",
            out.stdout
        );
        assert!(
            out.stdout.contains("value: i32 = 7"),
            "expected selected user frame locals:\n{}",
            out.stdout
        );

        // `catch panic` then `catch panic off` lets a caught panic run to exit 0.
        let tag2 = t.tag();
        let out2 = transcript::launch_batch(
            &tag2,
            &fixture,
            &["--caught"],
            &["catch panic", "catch panic off", "continue"],
        );
        assert!(out2.status.success(), "status {}: {out2:?}", out2.status);
        assert!(
            out2.stdout.contains("process exited with status 0"),
            "expected normal exit:\n{}",
            out2.stdout
        );
        assert!(
            !out2.stdout.contains("stopped: panic"),
            "unexpected panic stop after catch panic off:\n{}",
            out2.stdout
        );
    });
}

/// JSON contract v1: `catch panic` returns `{ "panic": true }` and the panic stop has
/// `"reason": "panic"`, `"detail": "boom 7"`, and the user's `location`.
#[test]
fn json_mode_reports_panic_stop_reason_and_detail()
{
    run_with_cli(|t| {
        let fixture = fixture!("panics");
        let line = fixture.marker_line("formatted_panic");
        let tag = t.tag();
        let out = transcript::launch_batch_with(
            &tag,
            &fixture,
            &["--json"],
            &["--formatted"],
            &["catch panic", "continue", "quit"],
            None,
        );
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        assert_eq!(out.stderr, "", "{out:?}");

        let messages: Vec<Message> = out
            .stdout
            .lines()
            .map(|l| Message::from_line(l).unwrap_or_else(|e| panic!("bad JSON {e}: {l}")))
            .collect();

        let catch_resp = messages.iter().find_map(|msg| match msg {
            Message::Response(resp) if resp.command == "catch" => Some(&resp.data),
            _ => None,
        });
        assert_eq!(
            catch_resp,
            Some(&ResponseData::Catch(Catch {
                panic: true,
                err: Some(ErrorCatch::Off),
                discarded_chains: None,
                notices: Vec::new()
            }))
        );

        let panic_stop = messages.iter().find_map(|msg| match msg {
            Message::Response(resp) if resp.command == "continue" => match &resp.data {
                ResponseData::Stop(stop) => Some(stop),
                _ => None,
            },
            _ => None,
        });
        let stop = panic_stop.expect("continue stop response");
        assert_eq!(stop.reason, StopReason::Panic);
        assert!(!stop.terminal);
        assert_eq!(stop.detail.as_deref(), Some("boom 7"));
        let loc = stop.location.as_ref().expect("panic location");
        assert!(
            loc.function.as_deref().is_some_and(|f| f.contains("trigger_formatted")),
            "{loc:?}"
        );
        assert!(
            loc.file.as_deref().is_some_and(|f| f.ends_with("fixtures/panics.rs")),
            "{loc:?}"
        );
        assert_eq!(loc.line, Some(line));
    });
}
