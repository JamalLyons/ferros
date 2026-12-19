//! `ferros dap` driven with the request shapes Zed 1.31 sends (issue #462).
//!
//! The arguments below were recorded from Zed's debugger running `ferros dap` through the
//! `dap.CodeLLDB.binary` override in `docs/guide/editors/zed.md`, with the logging shim
//! `tools/dx-walkthrough/ferros-logged`. Zed adds keys ferros does not read (`request`, `name`,
//! `sourceLanguages`, `singleThread`, `restart`) and sends `setBreakpoints` before
//! `attach`; these tests pin that ferros accepts them. Paths, pids and thread ids are the
//! fixture's, not the recording's.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_tests::dap_client::DapClient;
use ferros_tests::fixture::Fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};
use serde_json::{Value, json};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// Zed 1.31's `initialize` arguments, verbatim (Zed names the borrowed adapter).
fn zed_initialize() -> Value
{
    json!({
        "clientID": "zed",
        "clientName": "Zed",
        "adapterID": "CodeLLDB",
        "locale": "en-US",
        "linesStartAt1": true,
        "columnsStartAt1": true,
        "pathFormat": "path",
        "supportsVariableType": true,
        "supportsVariablePaging": false,
        "supportsRunInTerminalRequest": true,
        "supportsMemoryReferences": true,
        "supportsProgressReporting": false,
        "supportsInvalidatedEvent": false,
        "supportsMemoryEvent": false,
        "supportsArgsCanBeInterpretedByShell": false,
        "supportsStartDebuggingRequest": true,
        "supportsANSIStyling": true
    })
}

/// The response to `command`, asserting it succeeded.
fn ok(dap: &mut DapClient, command: &str, arguments: Value) -> Value
{
    let response = dap.request(command, arguments);
    assert_eq!(response["success"], true, "{command}: {response}");
    response["body"].clone()
}

/// `setBreakpoints` for `fixture`'s source at `markers`, as Zed sends it.
fn set_markers(dap: &mut DapClient, fixture: &Fixture, markers: &[&str]) -> Vec<Value>
{
    let path = fixture.source_path().to_str().expect("utf-8 path").to_owned();
    let name = fixture
        .source_path()
        .file_name()
        .expect("a file name")
        .to_str()
        .expect("utf-8 name")
        .to_owned();
    let breakpoints: Vec<Value> = markers
        .iter()
        .map(|marker| json!({"line": fixture.marker_line(marker)}))
        .collect();
    let body = ok(
        dap,
        "setBreakpoints",
        json!({"source": {"name": name, "path": path}, "breakpoints": breakpoints, "sourceModified": false}),
    );
    body["breakpoints"].as_array().expect("breakpoints").clone()
}

/// What Zed does after every stop: `threads`, `stackTrace` of the stopped thread, then
/// `scopes` and `variables` of its top frame. Returns the top frame and its locals.
fn refresh(dap: &mut DapClient, thread: i64) -> (Value, Vec<Value>)
{
    ok(dap, "threads", json!({}));
    let trace = ok(dap, "stackTrace", json!({"threadId": thread}));
    let frame = trace["stackFrames"][0].clone();
    let scopes = ok(dap, "scopes", json!({"frameId": frame["id"]}));
    let locals = scopes["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .find(|scope| scope["name"] == "Locals")
        .unwrap_or_else(|| panic!("no Locals scope: {scopes}"))
        .clone();
    let variables = ok(dap, "variables", json!({"variablesReference": locals["variablesReference"]}));
    (frame, variables["variables"].as_array().expect("variables").clone())
}

/// The next `stopped` event's body, asserting its reason.
fn stopped(dap: &mut DapClient, reason: &str) -> Value
{
    let body = dap.wait_event("stopped")["body"].clone();
    assert_eq!(body["reason"], reason, "{body}");
    body
}

/// The stop is in `function` of `fixture` at `marker`'s line.
fn assert_at(frame: &Value, fixture: &Fixture, function: &str, marker: &str)
{
    let expected = format!("ferros_fixture_{}::{function}", fixture.name());
    assert_eq!(frame["name"], expected.as_str(), "{frame}");
    assert_eq!(frame["line"], fixture.marker_line(marker), "{frame}");
}

fn value_of<'a>(variables: &'a [Value], name: &str) -> &'a Value
{
    &variables
        .iter()
        .find(|variable| variable["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {variables:#?}"))["value"]
}

/// Zed's launch session: a breakpoint set after `launch`, the stop refresh, `stepIn` and
/// `stepOut` with `singleThread: false`, a `repl` evaluate (a path, then an expression
/// that is not one), and `terminate` with `restart: false`.
#[test]
fn zed_launch_session_steps_evaluates_and_terminates()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let mut dap = DapClient::start();

        let capabilities = ok(&mut dap, "initialize", zed_initialize());
        assert_eq!(capabilities["supportsConfigurationDoneRequest"], true, "{capabilities}");
        dap.wait_event("initialized");
        let cwd = fixture
            .source_path()
            .parent()
            .expect("a parent")
            .to_str()
            .expect("utf-8")
            .to_owned();
        ok(
            &mut dap,
            "launch",
            json!({
                "request": "launch",
                "program": fixture.path(),
                "args": [tag.as_str()],
                "cwd": cwd,
                "stopOnEntry": false,
                "sourceLanguages": ["rust"],
                "name": "Ferros: Launch nested_calls"
            }),
        );
        let set = set_markers(&mut dap, &fixture, &["call_a"]);
        assert_eq!(set[0]["verified"], true, "{set:?}");
        ok(&mut dap, "configurationDone", json!({}));

        let hit = stopped(&mut dap, "breakpoint");
        let thread = hit["threadId"].as_i64().expect("a thread id");
        let (frame, _) = refresh(&mut dap, thread);
        assert_at(&frame, &fixture, "main", "call_a");

        ok(&mut dap, "stepIn", json!({"threadId": thread, "singleThread": false}));
        stopped(&mut dap, "step");
        let (frame, locals) = refresh(&mut dap, thread);
        assert_at(&frame, &fixture, "level_a", "in_a");
        assert_eq!(value_of(&locals, "val"), "40", "{locals:#?}");

        let val = ok(
            &mut dap,
            "evaluate",
            json!({"expression": "val", "frameId": frame["id"], "context": "repl"}),
        );
        assert_eq!(val["result"], "40", "{val}");
        let sum = dap.request(
            "evaluate",
            json!({"expression": "1 + 1", "frameId": frame["id"], "context": "repl"}),
        );
        assert_eq!(sum["success"], false, "{sum}");
        assert!(
            sum["message"].as_str().is_some_and(|m| m.starts_with("invalid path '1 + 1'")),
            "{sum}"
        );

        ok(&mut dap, "stepOut", json!({"threadId": thread, "singleThread": false}));
        stopped(&mut dap, "step");
        let (frame, _) = refresh(&mut dap, thread);
        assert_at(&frame, &fixture, "main", "call_a");

        ok(&mut dap, "terminate", json!({"restart": false}));
        dap.wait_event("terminated");
    });
}

/// Zed's attach session: `setBreakpoints` before `attach` is pending ("the program has not
/// started"), `attach` (with Zed's extra keys) verifies it with a `changed` event, the
/// running program stops there, and `disconnect` with `terminateDebuggee: false` leaves
/// it running.
#[test]
fn zed_attach_verifies_pending_breakpoints_and_detach_leaves_it_running()
{
    use crate::lifecycle::process_state;

    run(|t| {
        let fixture = fixture!("loop_counter");
        let mut target = t.spawn(&fixture, &["100000"]);
        let pid = target.pid().raw();
        let mut dap = DapClient::start();

        ok(&mut dap, "initialize", zed_initialize());
        dap.wait_event("initialized");
        let pending = set_markers(&mut dap, &fixture, &["tick_body"]);
        assert_eq!(pending[0]["verified"], false, "{pending:?}");
        assert_eq!(pending[0]["message"], "the program has not started", "{pending:?}");
        let id = pending[0]["id"].clone();

        ok(
            &mut dap,
            "attach",
            json!({"request": "attach", "pid": pid, "name": "Ferros: Attach loop_counter", "cwd": "/"}),
        );
        let changed = dap.wait_event("breakpoint")["body"].clone();
        assert_eq!(changed["reason"], "changed", "{changed}");
        assert_eq!(changed["breakpoint"]["id"], id, "{changed}");
        assert_eq!(changed["breakpoint"]["verified"], true, "{changed}");
        ok(&mut dap, "configurationDone", json!({}));

        let hit = stopped(&mut dap, "breakpoint");
        assert_eq!(hit["hitBreakpointIds"], json!([id]), "{hit}");
        let thread = hit["threadId"].as_i64().expect("a thread id");
        let (frame, locals) = refresh(&mut dap, thread);
        assert_at(&frame, &fixture, "tick", "tick_body");
        assert!(locals.iter().any(|local| local["name"] == "counter"), "{locals:#?}");

        ok(
            &mut dap,
            "disconnect",
            json!({"restart": false, "terminateDebuggee": false, "suspendDebuggee": false}),
        );
        drop(dap);

        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            target.try_wait().expect("check target status"),
            None,
            "detach ended the program"
        );
        let state = process_state(pid);
        assert!(!state.starts_with('T'), "detach left the program stopped (state {state:?})");
    });
}
