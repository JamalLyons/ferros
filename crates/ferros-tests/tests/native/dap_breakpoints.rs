//! `ferros dap` breakpoints and execution control against real fixtures (issue #459):
//! `setBreakpoints`, `setFunctionBreakpoints`, `continue`, `next`, `stepIn`, `stepOut`,
//! `pause`, and the `stopped` reasons they lead to.
//!
//! A stop's position is read from the `stopped` event's `description` (the function and
//! `file:line` the REPL prints for the same stop); `dap_inspect` covers `stackTrace`.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use ferros_tests::dap_client::DapClient;
use ferros_tests::fixture::Fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::relative_paths::{Member, RelativePaths};
use ferros_tests::{fixture, transcript};
use serde_json::{Value, json};

/// Iterations so `loop_counter` outlives the test (10 ms each).
const LONG_LOOP: &str = "100000";

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

fn initialize(dap: &mut DapClient)
{
    let initialize = dap.request("initialize", json!({"adapterID": "ferros"}));
    assert_eq!(initialize["success"], true, "{initialize}");
    assert_eq!(initialize["body"]["supportsFunctionBreakpoints"], true, "{initialize}");
    assert_eq!(initialize["body"]["supportsConditionalBreakpoints"], true, "{initialize}");
    assert_eq!(initialize["body"]["supportsHitConditionalBreakpoints"], true, "{initialize}");
    assert_eq!(initialize["body"]["supportsLogPoints"], true, "{initialize}");
}

/// `launch` `fixture` with `args` (the test's tag last), stopped until
/// `configurationDone`.
fn launch(dap: &mut DapClient, fixture: &Fixture, args: &[&str])
{
    let launch = dap.request("launch", json!({"program": fixture.path(), "args": args}));
    assert_eq!(launch["success"], true, "{launch}");
}

/// The source path of `fixture`, as an editor sends it.
fn source(fixture: &Fixture) -> String
{
    fixture.source_path().to_str().expect("utf-8 path").to_owned()
}

/// Set the breakpoints of `fixture`'s source to `lines` and return the reported list.
fn set_lines(dap: &mut DapClient, fixture: &Fixture, lines: &[u32]) -> Vec<Value>
{
    let breakpoints: Vec<Value> = lines.iter().map(|line| json!({"line": line})).collect();
    let response = dap.request(
        "setBreakpoints",
        json!({"source": {"path": source(fixture)}, "breakpoints": breakpoints}),
    );
    assert_eq!(response["success"], true, "{response}");
    response["body"]["breakpoints"].as_array().expect("breakpoints").clone()
}

/// The next `stopped` event's body.
fn stopped(dap: &mut DapClient) -> Value
{
    dap.wait_event("stopped")["body"].clone()
}

fn thread_of(body: &Value) -> i64
{
    body["threadId"].as_i64().expect("a thread id")
}

/// The stop described by `body` is in `function` of `fixture` at `marker`'s line, as the
/// REPL reports it (`<crate>::<function> at <path>:<line>`).
fn assert_at(body: &Value, fixture: &Fixture, function: &str, marker: &str)
{
    let description = body["description"]
        .as_str()
        .unwrap_or_else(|| panic!("no description: {body}"));
    let expected = format!("ferros_fixture_{}::{function} at ", fixture.name());
    let location = description
        .strip_prefix(expected.as_str())
        .unwrap_or_else(|| panic!("not in {function}: {body}"));
    let line = format!("/fixtures/{}.rs:{}", fixture.name(), fixture.marker_line(marker));
    assert!(location.ends_with(&line), "not at {marker} ({line}): {body}");
}

/// No `stopped` event arrives within `window`, counting from now.
fn assert_no_stop(dap: &mut DapClient, window: Duration, why: &str)
{
    let from = dap.received().len();
    // A `threads` request is answered at once, after any event the server had already
    // written, so polling it reads events in as they come without blocking on one.
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        let _ = dap.request("threads", Value::Null);
        std::thread::sleep(Duration::from_millis(20));
    }
    let stops: Vec<&Value> = dap.received()[from..]
        .iter()
        .filter(|message| message["event"] == "stopped")
        .collect();
    assert!(stops.is_empty(), "{why}: {stops:#?}");
}

/// setBreakpoints before the start resolves at launch (a `breakpoint` event); continue
/// stops there with reason `breakpoint` and its id; stepIn, stepOut and next stop with
/// reason `step` where the REPL's `step`, `finish` and `next` do (see
/// `cli::source_steps_name_the_line_they_stop_on`); clearing the source removes the
/// breakpoint, so the program runs to its end.
#[test]
fn breakpoint_continue_and_steps_move_as_the_repl_does()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let call_a = fixture.marker_line("call_a");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        let pending = set_lines(&mut dap, &fixture, &[call_a]);
        assert_eq!(pending[0]["verified"], false, "{pending:?}");
        let id = pending[0]["id"].as_i64().expect("an id");
        launch(&mut dap, &fixture, &[tag.as_str()]);
        let changed = dap.wait_event("breakpoint");
        assert_eq!(changed["body"]["reason"], "changed", "{changed}");
        assert_eq!(changed["body"]["breakpoint"]["id"], id, "{changed}");
        assert_eq!(changed["body"]["breakpoint"]["verified"], true, "{changed}");
        assert_eq!(changed["body"]["breakpoint"]["line"], call_a, "{changed}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let hit = stopped(&mut dap);
        assert_eq!(hit["reason"], "breakpoint", "{hit}");
        assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
        assert_at(&hit, &fixture, "main", "call_a");
        let thread = thread_of(&hit);

        let step_in = dap.request("stepIn", json!({"threadId": thread}));
        assert_eq!(step_in["success"], true, "{step_in}");
        // The wait cursor is past the breakpoint stop, so this is the step's resume.
        let continued = dap.wait_event("continued");
        assert_eq!(continued["body"]["threadId"], thread, "{continued}");
        assert_eq!(continued["body"]["allThreadsContinued"], false, "{continued}");
        let after_step_in = stopped(&mut dap);
        assert_eq!(after_step_in["reason"], "step", "{after_step_in}");
        assert_eq!(thread_of(&after_step_in), thread);
        assert_at(&after_step_in, &fixture, "level_a", "in_a");

        let step_out = dap.request("stepOut", json!({"threadId": thread}));
        assert_eq!(step_out["success"], true, "{step_out}");
        let after_step_out = stopped(&mut dap);
        assert_eq!(after_step_out["reason"], "step", "{after_step_out}");
        assert_at(&after_step_out, &fixture, "main", "call_a");

        let next = dap.request("next", json!({"threadId": thread}));
        assert_eq!(next["success"], true, "{next}");
        let after_next = stopped(&mut dap);
        assert_eq!(after_next["reason"], "step", "{after_next}");
        assert_at(&after_next, &fixture, "main", "after_calls");

        assert_eq!(
            set_lines(&mut dap, &fixture, &[]),
            Vec::<Value>::new(),
            "a cleared source reports no breakpoints"
        );
        let resumed = dap.request("continue", json!({"threadId": thread}));
        assert_eq!(resumed["success"], true, "{resumed}");
        assert_eq!(resumed["body"]["allThreadsContinued"], true, "{resumed}");
        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// setBreakpoints while `loop_counter` runs is honored (the next stop is that
/// breakpoint) with no stop for the internal interrupt; pause stops the running program
/// with reason `pause`; clearing the source removes the breakpoint.
#[test]
fn set_breakpoints_while_running_and_pause()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        launch(&mut dap, &fixture, &[LONG_LOOP, tag.as_str()]);
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");

        // A function breakpoint with an unparsable condition is refused but takes a DAP
        // id and no engine id, so the ids below differ from the engine's.
        let refused = dap.request(
            "setFunctionBreakpoints",
            json!({"breakpoints": [{"name": "tick", "condition": "counter >"}]}),
        );
        assert_eq!(refused["body"]["breakpoints"][0]["verified"], false, "{refused}");

        // Let it run a few iterations, then set a breakpoint while it runs.
        assert_no_stop(&mut dap, Duration::from_millis(200), "a stop before any breakpoint");
        let set = set_lines(&mut dap, &fixture, &[fixture.marker_line("tick_body")]);
        assert_eq!(set[0]["verified"], true, "{set:?}");
        assert_eq!(set[0]["line"], fixture.marker_line("tick_body"), "{set:?}");
        let id = set[0]["id"].as_i64().expect("an id");
        assert_eq!(id, 2, "the engine's id is 1: {set:?}");
        let hit = stopped(&mut dap);
        assert_eq!(hit["reason"], "breakpoint", "the interrupt must not be reported: {hit}");
        assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
        assert_at(&hit, &fixture, "tick", "tick_body");
        let thread = thread_of(&hit);

        // Continue past it and stop there again, then clear the source while stopped
        // (`tick_body` traps every 10 ms, so a clear sent while running can race a hit
        // that is already being reported): after the next continue no stop follows.
        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        let again = stopped(&mut dap);
        assert_eq!(again["reason"], "breakpoint", "{again}");
        assert_eq!(
            set_lines(&mut dap, &fixture, &[]),
            Vec::<Value>::new(),
            "a cleared source reports no breakpoints"
        );
        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        dap.wait_event("continued");
        assert_no_stop(&mut dap, Duration::from_millis(300), "a cleared breakpoint still stops");

        let pause = dap.request("pause", json!({"threadId": thread}));
        assert_eq!(pause["success"], true, "{pause}");
        let paused = stopped(&mut dap);
        assert_eq!(paused["reason"], "pause", "{paused}");
        assert!(paused["threadId"].is_i64(), "{paused}");

        assert_eq!(dap.request("terminate", Value::Null)["success"], true);
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// setFunctionBreakpoints resolves a function and stops at its first line; an unknown
/// function is reported unverified with the lookup error.
#[test]
fn function_breakpoints_stop_at_the_function()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        launch(&mut dap, &fixture, &[tag.as_str()]);
        let response = dap.request(
            "setFunctionBreakpoints",
            json!({"breakpoints": [{"name": "level_b"}, {"name": "no_such_function"}]}),
        );
        assert_eq!(response["success"], true, "{response}");
        let breakpoints = response["body"]["breakpoints"].as_array().expect("breakpoints");
        assert_eq!(breakpoints[0]["verified"], true, "{response}");
        assert_eq!(breakpoints[0]["line"], fixture.marker_line("in_b"), "{response}");
        assert_eq!(breakpoints[1]["verified"], false, "{response}");
        assert!(breakpoints[1]["message"].is_string(), "{response}");
        let id = breakpoints[0]["id"].clone();
        assert_eq!(
            dap.request("setExceptionBreakpoints", json!({"filters": []}))["success"],
            true
        );
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let hit = stopped(&mut dap);
        assert_eq!(hit["reason"], "breakpoint", "{hit}");
        assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
        assert_at(&hit, &fixture, "level_b", "in_b");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// The controller's explicit-thread steps (what DAP `next`, `stepIn` and `stepOut` use)
/// step the thread named, not the selected one: with `main` selected, stepping a worker
/// over `worker_body`'s first line stops that worker on the next line.
#[test]
fn controller_steps_the_named_thread_not_the_selected_one()
{
    use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
    use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent};

    const STOP_TIMEOUT: Duration = Duration::from_secs(10);

    harness::run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let body = fixture.marker_line("worker_body");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        // No hold after the workers end; each worker sleeps 300 ms after the marker.
        controller
            .start(Target::Launch(
                LaunchSpec::new(fixture.path()).arg("0").arg("300").arg(tag.as_str()),
            ))
            .expect("launch");
        let (_, main) = controller.threads().expect("threads");
        let main = main.expect("the main thread");
        let breakpoint = controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "threads.rs".into(),
                line: body,
            })
            .expect("breakpoint");
        let next_stop = || loop {
            match controller.next_event(Some(STOP_TIMEOUT)).expect("controller alive") {
                Some(ControllerEvent::Stopped(event)) => return event,
                Some(ControllerEvent::Continued { .. }) => {}
                other => panic!("expected a stop, got {other:?}"),
            }
        };
        // Both workers hit the breakpoint once; take both stops so none is retained.
        controller.resume(ResumeMode::Continue).expect("continue");
        let first = next_stop();
        controller.resume(ResumeMode::Continue).expect("continue");
        let second = next_stop();
        let (StopEvent::Breakpoint { thread: a, .. }, StopEvent::Breakpoint { thread: worker, .. }) = (&first, &second)
        else {
            panic!("two breakpoint stops: {first:?}, {second:?}");
        };
        assert_ne!(a, worker, "each worker stops once");
        let worker = *worker;
        controller.delete_breakpoint(breakpoint.id).expect("delete");
        controller.select_thread(main).expect("select main");

        controller
            .resume(ResumeMode::StepOverThread(worker))
            .expect("step the worker");
        let stepped = next_stop();
        assert_eq!(stepped, StopEvent::SingleStep { thread: worker }, "the named thread stepped");
        let details = controller.stop_details(stepped).expect("details");
        assert_eq!(details.position.line, Some(body + 1), "{details:?}");

        // Step into, with `main` selected again: the worker enters the atomic load on
        // the next line (a step over would stay in `worker_body`). That load is the
        // standard library's, which `step` runs over by default (#782).
        controller
            .set_step_filter(ferros_controller::StepFilter::Off)
            .expect("enter std");
        let in_worker_body = |details: &ferros_controller::StopDetails| {
            details
                .position
                .function
                .as_deref()
                .is_some_and(|function| function.ends_with("::worker_body"))
        };
        controller.select_thread(main).expect("select main");
        controller
            .resume(ResumeMode::StepIntoThread(worker))
            .expect("step into on the worker");
        let stepped = next_stop();
        assert_eq!(
            stepped,
            StopEvent::SingleStep { thread: worker },
            "the named thread stepped in"
        );
        let details = controller.stop_details(stepped).expect("details");
        assert!(!in_worker_body(&details), "a step into stayed in worker_body: {details:?}");

        // Step out, with `main` selected: the worker returns to `worker_body`. A
        // breakpoint edit while that step runs is held for its stop, not turned into a
        // continue that would run the worker on.
        controller.select_thread(main).expect("select main");
        controller
            .resume(ResumeMode::StepOutThread(worker))
            .expect("step out on the worker");
        let held = controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "threads.rs".into(),
                line: fixture.marker_line("after_join"),
            })
            .expect("edit during the step out");
        let stepped = next_stop();
        assert_eq!(
            stepped,
            StopEvent::SingleStep { thread: worker },
            "the named thread stepped out"
        );
        let details = controller.stop_details(stepped).expect("details");
        assert!(in_worker_body(&details), "not back in worker_body: {details:?}");
        assert_eq!(details.position.line, Some(body + 1), "{details:?}");
        controller.delete_breakpoint(held.id).expect("delete");
    });
}

/// Moving a breakpoint while `loop_counter` runs (one setBreakpoints from `loop_sleep`
/// to `tick_body`) is one engine edit: the response reports the new line verified, and
/// the next stops reach it with its id.
#[test]
fn moving_a_breakpoint_while_running_is_one_edit()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let sleep = fixture.marker_line("loop_sleep");
        let body = fixture.marker_line("tick_body");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        launch(&mut dap, &fixture, &[LONG_LOOP, tag.as_str()]);
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");

        let first = set_lines(&mut dap, &fixture, &[sleep]);
        let old = first[0]["id"].as_i64().expect("an id");
        let hit = stopped(&mut dap);
        assert_eq!(hit["hitBreakpointIds"], json!([old]), "{hit}");
        let thread = thread_of(&hit);

        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        dap.wait_event("continued");
        let moved = set_lines(&mut dap, &fixture, &[body]);
        let new = moved[0]["id"].as_i64().expect("an id");
        assert_eq!(moved[0]["verified"], true, "{moved:?}");
        assert_eq!(moved[0]["line"], body, "{moved:?}");
        assert_ne!(new, old, "another location gets another id");

        // A hit at `loop_sleep` that beat the edit's interrupt is still reported, at
        // `loop_sleep` (with the old id, or none once the edit removed that breakpoint
        // before the stop was described). No stop lands anywhere else; then the
        // program reaches `tick_body`.
        let mut reached = false;
        for _ in 0..3 {
            let stop = stopped(&mut dap);
            assert_eq!(stop["reason"], "breakpoint", "{stop}");
            let ids = &stop["hitBreakpointIds"];
            if *ids == json!([new]) {
                assert_at(&stop, &fixture, "tick", "tick_body");
                reached = true;
                break;
            }
            assert!(ids.is_null() || *ids == json!([old]), "a stop for another breakpoint: {stop}");
            assert_at(&stop, &fixture, "main", "loop_sleep");
            assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        }
        assert!(reached, "never stopped at the moved breakpoint");

        assert_eq!(dap.request("terminate", Value::Null)["success"], true);
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Evaluate `expression` in the top frame of `thread` and return the result text.
fn evaluate_top(dap: &mut DapClient, thread: i64, expression: &str) -> String
{
    let stack = dap.request("stackTrace", json!({"threadId": thread, "levels": 1}));
    assert_eq!(stack["success"], true, "{stack}");
    let frame_id = stack["body"]["stackFrames"][0]["id"].as_i64().expect("frame id");
    let eval = dap.request(
        "evaluate",
        json!({"expression": expression, "frameId": frame_id, "context": "watch"}),
    );
    assert_eq!(eval["success"], true, "{eval}");
    eval["body"]["result"].as_str().expect("result string").to_owned()
}

/// A source breakpoint with `condition` stops only when the condition holds, and an
/// unparsable condition returns `verified: false` with the parser's message without
/// trapping.
#[test]
fn conditional_breakpoint_stops_when_condition_holds_and_rejects_unparsable()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let tick_body = fixture.marker_line("tick_body");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        launch(&mut dap, &fixture, &["20", tag.as_str()]);

        let response = dap.request(
            "setBreakpoints",
            json!({
                "source": {"path": source(&fixture)},
                "breakpoints": [
                    {"line": tick_body, "condition": "counter == 7"},
                    {"line": fixture.marker_line("loop_sleep"), "condition": "counter =="},
                ],
            }),
        );
        assert_eq!(response["success"], true, "{response}");
        let bps = response["body"]["breakpoints"].as_array().expect("breakpoints");
        assert_eq!(bps[0]["verified"], true, "{response}");
        assert_eq!(bps[1]["verified"], false, "{response}");
        assert_eq!(
            bps[1]["message"],
            ferros_core::values::ValueCondition::parse("counter ==").unwrap_err(),
            "{response}"
        );
        let id = bps[0]["id"].as_i64().expect("id");

        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let hit = stopped(&mut dap);
        assert_eq!(hit["reason"], "breakpoint", "{hit}");
        assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
        assert_at(&hit, &fixture, "tick", "tick_body");
        let thread = thread_of(&hit);
        assert_eq!(evaluate_top(&mut dap, thread, "counter"), "7");

        // No further stop: counter never equals 7 again.
        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// A breakpoint with `hitCondition` stops on the matching hit count (both source and
/// function breakpoints).
#[test]
fn hit_condition_breakpoint_stops_on_matching_hit()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        launch(&mut dap, &fixture, &["10", tag.as_str()]);

        // Function breakpoint with `hitCondition`: 5th hit of `tick` has `counter == 4`.
        let response = dap.request(
            "setFunctionBreakpoints",
            json!({"breakpoints": [{"name": "tick", "hitCondition": "== 5"}]}),
        );
        assert_eq!(response["success"], true, "{response}");
        let bps = response["body"]["breakpoints"].as_array().expect("breakpoints");
        assert_eq!(bps[0]["verified"], true, "{response}");
        let id = bps[0]["id"].as_i64().expect("id");

        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let hit = stopped(&mut dap);
        assert_eq!(hit["reason"], "breakpoint", "{hit}");
        assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
        assert_at(&hit, &fixture, "tick", "tick_body");
        let thread = thread_of(&hit);
        assert_eq!(evaluate_top(&mut dap, thread, "counter"), "4");

        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// A source breakpoint with `logMessage` emits DAP console `output` events without
/// stopping the program.
#[test]
fn logpoint_emits_console_output_without_stopping()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let tick_body = fixture.marker_line("tick_body");
        let mut dap = DapClient::start();

        initialize(&mut dap);
        launch(&mut dap, &fixture, &["5", tag.as_str()]);

        let response = dap.request(
            "setBreakpoints",
            json!({
                "source": {"path": source(&fixture)},
                "breakpoints": [{"line": tick_body, "logMessage": "tick counter={counter}"}],
            }),
        );
        assert_eq!(response["success"], true, "{response}");
        assert_eq!(response["body"]["breakpoints"][0]["verified"], true, "{response}");

        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");

        let stops: Vec<&Value> = dap
            .received()
            .iter()
            .filter(|message| message["event"] == "stopped")
            .collect();
        assert!(stops.is_empty(), "logpoint must not stop the program: {stops:#?}");

        let console: Vec<&str> = dap
            .received()
            .iter()
            .filter(|message| message["event"] == "output" && message["body"]["category"] == "console")
            .filter_map(|message| message["body"]["output"].as_str())
            .collect();
        let expected: Vec<String> = (0..5).map(|n| format!("tick counter={n}\n")).collect();
        assert_eq!(console, expected, "all received: {:#?}", dap.received());

        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// `initialize` offers the `hardware` breakpoint mode, and a source breakpoint with
/// `mode: "hardware"` stops at its line like a software one; an unknown mode is reported
/// unverified and set nowhere.
#[test]
fn hardware_breakpoint_mode_stops_at_its_line()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("tick_body");
        let mut dap = DapClient::start();

        let initialize = dap.request("initialize", json!({"adapterID": "ferros"}));
        assert_eq!(initialize["success"], true, "{initialize}");
        let modes = initialize["body"]["breakpointModes"].as_array().expect("breakpointModes");
        assert_eq!(modes.len(), 1, "{initialize}");
        assert_eq!(modes[0]["mode"], "hardware", "{initialize}");
        assert_eq!(modes[0]["appliesTo"], json!(["source"]), "{initialize}");

        launch(&mut dap, &fixture, &["2", tag.as_str()]);
        let response = dap.request(
            "setBreakpoints",
            json!({"source": {"path": source(&fixture)}, "breakpoints": [
                {"line": line, "mode": "hardware"},
                {"line": fixture.marker_line("loop_sleep"), "mode": "turbo"},
            ]}),
        );
        assert_eq!(response["success"], true, "{response}");
        let breakpoints = response["body"]["breakpoints"].as_array().expect("breakpoints");
        assert_eq!(breakpoints[0]["verified"], true, "{response}");
        assert_eq!(breakpoints[1]["verified"], false, "{response}");
        assert!(
            breakpoints[1]["message"]
                .as_str()
                .is_some_and(|message| message.contains("unknown breakpoint mode 'turbo'")),
            "{response}"
        );
        let id = breakpoints[0]["id"].as_i64().expect("an id");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        for _ in 0..2 {
            let hit = stopped(&mut dap);
            assert_eq!(hit["reason"], "breakpoint", "{hit}");
            assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
            assert_at(&hit, &fixture, "tick", "tick_body");
            let resumed = dap.request("continue", json!({"threadId": thread_of(&hit)}));
            assert_eq!(resumed["success"], true, "{resumed}");
        }
        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Issue #1451: an editor's absolute path sets a breakpoint in a build whose debug info
/// records relative paths, in the right one of two files named `src/main.rs`.
#[test]
fn absolute_path_matches_a_relative_debug_info_path()
{
    run(|t| {
        let tag = t.tag();
        let built = RelativePaths::build(t, Member::Relative);
        let mut dap = DapClient::start();
        initialize(&mut dap);
        launch(&mut dap, &built.fixture, &[tag.as_str()]);
        let mut set = |file: &str, marker: &str| {
            let (path, line) = built.location(file, marker);
            let response = dap.request(
                "setBreakpoints",
                json!({"source": {"path": path}, "breakpoints": [{"line": line}]}),
            );
            let breakpoint = &response["body"]["breakpoints"][0];
            assert_eq!(breakpoint["verified"], true, "{response}");
            assert_eq!(breakpoint["line"], line, "{response}");
            breakpoint["id"].as_i64().expect("an id")
        };
        let ids = [set("member/src/main.rs", "in_member"), set("src/main.rs", "in_main")];
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        for (id, function) in ids.into_iter().zip(["member_add at ", "app::main at "]) {
            let hit = stopped(&mut dap);
            assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
            let description = hit["description"].as_str().unwrap_or_default();
            assert!(description.starts_with(function), "{hit}");
            let resumed = dap.request("continue", json!({"threadId": thread_of(&hit)}));
            assert_eq!(resumed["success"], true, "{resumed}");
        }
        assert_eq!(dap.wait_event("exited")["body"]["exitCode"], 0);
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Issue #1406: with the map Cargo writes for `trim-paths`, or with `--source-map`, an
/// editor's absolute path sets the breakpoint and `stackTrace` names the file to open.
/// Without either, `stackTrace` has the recorded path and the debug console says why, once.
#[test]
fn trimmed_paths_reach_the_editor()
{
    run(|t| {
        let tag = t.tag();
        let built = RelativePaths::build(t, Member::Relative);
        let (main, line) = built.location("src/main.rs", "in_main");
        // The path in the top frame of the stop in `main`, and the console's notes.
        let top_frame = |options: &[&str]| {
            let mut dap = DapClient::start_with_args(options);
            initialize(&mut dap);
            launch(&mut dap, &built.fixture, &[tag.as_str()]);
            let set = dap.request(
                "setBreakpoints",
                json!({"source": {"path": main}, "breakpoints": [{"line": line}]}),
            );
            assert_eq!(set["body"]["breakpoints"][0]["verified"], true, "{set}");
            assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
            let thread = thread_of(&stopped(&mut dap));
            let stack = dap.request("stackTrace", json!({"threadId": thread, "levels": 1}));
            let path = stack["body"]["stackFrames"][0]["source"]["path"].clone();
            assert_eq!(dap.request("next", json!({"threadId": thread}))["success"], true);
            stopped(&mut dap);
            let notes: Vec<String> = dap
                .received()
                .iter()
                .filter(|message| message["event"] == "output" && message["body"]["category"] == "console")
                .filter_map(|message| message["body"]["output"].as_str().map(str::to_owned))
                .collect();
            assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
            (path.as_str().unwrap_or_default().to_owned(), notes)
        };
        let (path, notes) = top_frame(&[]);
        assert_eq!(path, "./src/main.rs");
        let [note] = &notes[..] else {
            panic!("expected one note: {notes:?}");
        };
        assert!(note.starts_with("note: no source for src/main.rs: "), "{note}");

        let given = format!(".={}", built.directory.display());
        assert_eq!(top_frame(&["--source-map", &given]), (main.clone(), Vec::new()));
        built.write_map("app", &built.directory, std::path::Path::new("/no/rust-src"));
        assert_eq!(top_frame(&[]), (main.clone(), Vec::new()));
    });
}
