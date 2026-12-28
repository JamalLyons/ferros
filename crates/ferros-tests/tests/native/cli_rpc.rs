//! The long-lived request loop over pipes (issue #457): JSON-RPC 2.0 (`ferros rpc launch`)
//! and interactive JSON-lines (`ferros launch --json` without a script).
//!
//! Both framings run one scenario against `loop_counter`: set a breakpoint, continue,
//! receive the stop as a notification, read locals, set a breakpoint while the program
//! runs, interrupt the running loop, survive a malformed line, and quit.
#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferros_tests::harness::{self, TestContext};
use ferros_tests::newer_compiler::{Newer, NewerCompiler};
use ferros_tests::stale_source::{self, StaleSource};
use ferros_tests::transcript::{self, JsonSession};
use ferros_tests::{Fixture, fixture};
use serde_json::{Value, json};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framing
{
    JsonRpc,
    Lines,
}

/// One line ferros wrote, classified.
#[derive(Debug)]
enum Reply
{
    /// A response: the request id, the payload `type` and its `data`.
    Response
    {
        id: Value, kind: String, data: Value
    },
    /// An error: the request id and the error object (contract v1 shape: `code` string,
    /// `message`).
    Error
    {
        id: Value, code: String, message: String
    },
    /// An event and its payload (without `version`).
    Event
    {
        name: String, data: Value
    },
}

/// A client of one framing over a [`JsonSession`].
struct Client
{
    framing: Framing,
    session: JsonSession,
    next_id: u64,
    /// Every line read, for failure messages.
    log: Vec<String>,
}

impl Client
{
    fn launch(t: &TestContext, framing: Framing, fixture: &Fixture, args: &[&str]) -> Self
    {
        let leading: &[&str] = match framing {
            Framing::JsonRpc => &["rpc", "launch"],
            Framing::Lines => &["launch", "--json"],
        };
        Self::new(framing, JsonSession::launch(t.tag(), fixture, leading, args))
    }

    fn attach(t: &TestContext, framing: Framing, pid: u32) -> Self
    {
        let leading: &[&str] = match framing {
            Framing::JsonRpc => &["rpc", "attach"],
            Framing::Lines => &["attach", "--json"],
        };
        Self::new(framing, JsonSession::attach(t.tag(), leading, pid))
    }

    fn new(framing: Framing, session: JsonSession) -> Self
    {
        Self {
            framing,
            session,
            next_id: 1,
            log: Vec::new(),
        }
    }

    /// Send `command` with `args`; returns its id.
    fn send(&mut self, command: &str, args: &str) -> Value
    {
        let id = json!(self.next_id);
        self.next_id += 1;
        let line = match self.framing {
            Framing::JsonRpc => json!({"jsonrpc": "2.0", "id": id, "method": command, "params": {"args": args}}),
            Framing::Lines => json!({"version": 1, "id": id, "command": command, "args": args}),
        };
        self.session.send(&line.to_string());
        id
    }

    fn read(&mut self) -> Reply
    {
        let line = self.session.next_line();
        self.log.push(line.clone());
        let value: Value =
            serde_json::from_str(&line).unwrap_or_else(|err| panic!("not JSON: {err}: {line}\n{}", self.log.join("\n")));
        let object = value.as_object().unwrap_or_else(|| panic!("not an object: {line}"));
        match self.framing {
            Framing::JsonRpc => {
                assert_eq!(object["jsonrpc"], "2.0", "{line}");
                if let Some(method) = object.get("method").and_then(Value::as_str) {
                    let name = method
                        .strip_prefix("event/")
                        .unwrap_or_else(|| panic!("notification is not an event: {line}"));
                    let mut data = object["params"].clone();
                    assert_eq!(data["version"], 1, "{line}");
                    data.as_object_mut().expect("params object").remove("version");
                    return Reply::Event {
                        name: name.to_owned(),
                        data,
                    };
                }
                assert!(object.contains_key("id"), "a response without id: {line}");
                if let Some(error) = object.get("error") {
                    let code = &error["data"]["code"];
                    assert_eq!(error["data"]["version"], 1, "{line}");
                    assert!(error["code"].is_i64(), "{line}");
                    return Reply::Error {
                        id: object["id"].clone(),
                        code: code.as_str().expect("code").to_owned(),
                        message: error["message"].as_str().expect("message").to_owned(),
                    };
                }
                let result = &object["result"];
                assert_eq!(result["version"], 1, "{line}");
                Reply::Response {
                    id: object["id"].clone(),
                    kind: result["type"].as_str().expect("type").to_owned(),
                    data: result["data"].clone(),
                }
            }
            Framing::Lines => {
                assert_eq!(object["version"], 1, "{line}");
                match object["kind"].as_str() {
                    Some("event") => Reply::Event {
                        name: object["event"].as_str().expect("event").to_owned(),
                        data: object["data"].clone(),
                    },
                    Some("error") => Reply::Error {
                        id: object["id"].clone(),
                        code: object["error"]["code"].as_str().expect("code").to_owned(),
                        message: object["error"]["message"].as_str().expect("message").to_owned(),
                    },
                    Some("response") => Reply::Response {
                        id: object["id"].clone(),
                        kind: object["type"].as_str().expect("type").to_owned(),
                        data: object["data"].clone(),
                    },
                    other => panic!("unknown kind {other:?}: {line}"),
                }
            }
        }
    }

    /// Read until the event `name` arrives, failing on any response or error first.
    fn expect_event(&mut self, name: &str) -> Value
    {
        loop {
            match self.read() {
                Reply::Event { name: got, data } if got == name => return data,
                Reply::Event { name: got, .. } if got == "output" || got == "continued" => {}
                other => panic!("expected event {name}, got {other:?}\n{}", self.log.join("\n")),
            }
        }
    }

    /// Read until the response to `id`, skipping `output` and `continued` events and
    /// failing on anything else. Returns its `type` and `data`.
    fn expect_response(&mut self, id: &Value) -> (String, Value)
    {
        loop {
            match self.read() {
                Reply::Response { id: got, kind, data } if &got == id => return (kind, data),
                Reply::Event { name, .. } if name == "output" || name == "continued" => {}
                other => panic!("expected the response to {id}, got {other:?}\n{}", self.log.join("\n")),
            }
        }
    }

    /// Send `command` with structured JSON `params`/`args`; returns its id.
    fn send_structured(&mut self, command: &str, params: &Value) -> Value
    {
        let id = json!(self.next_id);
        self.next_id += 1;
        let line = match self.framing {
            Framing::JsonRpc => json!({"jsonrpc": "2.0", "id": id, "method": command, "params": params}),
            Framing::Lines => json!({"version": 1, "id": id, "command": command, "args": params}),
        };
        self.session.send(&line.to_string());
        id
    }

    /// Read until the error for `id`, skipping `output` and `continued` events.
    fn expect_error(&mut self, id: &Value) -> (String, String)
    {
        loop {
            match self.read() {
                Reply::Error { id: got, code, message } if &got == id => return (code, message),
                Reply::Event { name, .. } if name == "output" || name == "continued" => {}
                other => panic!("expected an error for {id}, got {other:?}\n{}", self.log.join("\n")),
            }
        }
    }

    /// Send `command` and read its response.
    fn request(&mut self, command: &str, args: &str) -> (String, Value)
    {
        let id = self.send(command, args);
        self.expect_response(&id)
    }
}

/// The scenario both framings pass.
fn scenario(t: &TestContext, framing: Framing)
{
    let fixture = fixture!("loop_counter");
    let tick = fixture.marker_line("tick_body");
    // Long enough that the loop is still running at `quit`.
    let mut client = Client::launch(t, framing, &fixture, &["1000000"]);

    let launched = client.expect_event("launched");
    assert!(launched["pid"].as_u64().is_some_and(|pid| pid > 0), "{launched}");

    // Set a breakpoint while stopped at entry.
    let (kind, data) = client.request("break", &format!("loop_counter.rs:{tick}"));
    assert_eq!(kind, "breakpoint");
    assert_eq!(data["id"], 1);
    assert!(!data["sites"].as_array().expect("sites").is_empty(), "{data}");

    // `continue` answers at once; the stop comes as a notification.
    let (kind, data) = client.request("continue", "");
    assert_eq!((kind.as_str(), &data["state"]), ("status", &json!("running")), "{data}");
    let stop = client.expect_event("stopped");
    assert_eq!(stop["reason"], "breakpoint", "{stop}");
    assert_eq!(stop["breakpoint_id"], 1, "{stop}");
    assert_eq!(stop["location"]["line"], tick, "{stop}");

    // Read locals at the stop.
    let (kind, data) = client.request("locals", "");
    assert_eq!(kind, "locals");
    let names: Vec<&str> = data["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .filter_map(|variable| variable["name"].as_str())
        .collect();
    assert!(names.contains(&"counter"), "locals: {data}");

    // Let it run without the breakpoint, then set one while it runs: the edit is served
    // during the run and the new breakpoint stops the program.
    let (kind, _) = client.request("delete", "1");
    assert_eq!(kind, "breakpoint_deleted");
    let (kind, data) = client.request("continue", "");
    assert_eq!((kind.as_str(), &data["state"]), ("status", &json!("running")), "{data}");
    let (kind, data) = client.request("status", "");
    assert_eq!((kind.as_str(), &data["state"]), ("status", &json!("running")), "{data}");
    let (kind, data) = client.request("break", "ferros_fixture_loop_counter::tick");
    assert_eq!(kind, "breakpoint");
    assert_eq!(data["id"], 2);
    let stop = client.expect_event("stopped");
    assert_eq!(
        (&stop["reason"], &stop["breakpoint_id"]),
        (&json!("breakpoint"), &json!(2)),
        "{stop}"
    );

    // Interrupt the running loop: the answer is the stop it caused.
    let (kind, _) = client.request("delete", "2");
    assert_eq!(kind, "breakpoint_deleted");
    let (kind, _) = client.request("continue", "");
    assert_eq!(kind, "status");
    let (kind, stop) = client.request("interrupt", "");
    assert_eq!((kind.as_str(), &stop["reason"]), ("stop", &json!("interrupted")), "{stop}");
    assert!(stop["thread_id"].is_u64(), "interrupt should name a thread: {stop}");
    assert!(stop["pc"].is_string(), "interrupt should report pc: {stop}");
    assert!(stop["location"].is_object(), "interrupt should report location: {stop}");
    assert!(stop["source_line"].is_string(), "interrupt should report source_line: {stop}");
    let (kind, data) = client.request("status", "");
    assert_eq!((kind.as_str(), &data["state"]), ("status", &json!("stopped")), "{data}");

    // A malformed line gets a parse error and the session goes on.
    client.session.send(r#"{"jsonrpc": "2.0", "id": 99, "method": "#);
    match client.read() {
        Reply::Error { id, code, .. } => {
            assert_eq!((id, code.as_str()), (Value::Null, "parse_error"));
        }
        other => panic!("expected a parse error, got {other:?}"),
    }
    let (kind, _) = client.request("status", "");
    assert_eq!(kind, "status");

    // An unknown command is an error naming it, answered with the request's id.
    let id = client.send("definitely_not_a_command", "");
    match client.read() {
        Reply::Error { id: got, code, message } => {
            assert_eq!((got, code.as_str()), (id, "unknown_command"));
            assert!(message.contains("definitely_not_a_command"), "{message}");
        }
        other => panic!("expected an error, got {other:?}"),
    }

    // `quit` kills the launched program and ends ferros, with nothing after its answer.
    let (kind, data) = client.request("quit", "");
    assert_eq!((kind.as_str(), &data["action"]), ("quit", &json!("killed")), "{data}");
    let stderr = client.session.stderr();
    let (status, rest) = client.session.wait_exit();
    assert!(status.success(), "status {status}; stderr: {stderr}");
    assert!(rest.is_empty(), "lines after quit: {rest:?}");
    assert_eq!(stderr, "");
}

#[test]
fn json_rpc_drives_a_session_over_pipes()
{
    run(|t| scenario(t, Framing::JsonRpc));
}

#[test]
fn json_lines_drives_the_same_session_over_pipes()
{
    run(|t| scenario(t, Framing::Lines));
}

/// #534: attach to `loop_counter`, send `detach` with `args`, and check the answer
/// (`quit` with `action`) and that ferros then exits cleanly with nothing more written.
/// Returns the target, already past its exit gate when `suspended` is false.
fn attach_and_detach(
    t: &TestContext,
    framing: Framing,
    args: &str,
    action: &str,
) -> (ferros_tests::harness::Spawned, PathBuf)
{
    let (_, gate) = t.scratch_file("ferros-rpc-detach", ".gate");
    let gate_path = gate.to_str().expect("UTF-8 gate path").to_owned();
    let target = t.spawn(&fixture!("loop_counter"), &["0", "--exit-gate", &gate_path]);
    let pid = target.pid().raw();
    let mut client = Client::attach(t, framing, pid);
    let attached = client.expect_event("attached");
    assert_eq!(attached["pid"], pid, "{attached}");

    let (kind, data) = client.request("detach", args);
    assert_eq!(kind, "quit", "{data}");
    assert_eq!((&data["action"], &data["pid"]), (&json!(action), &json!(pid)), "{data}");
    let stderr = client.session.stderr();
    let (status, rest) = client.session.wait_exit();
    assert!(status.success(), "status {status}; stderr: {stderr}");
    assert!(rest.is_empty(), "lines after detach: {rest:?}");
    (target, gate)
}

/// #534: `detach --suspended` over either framing leaves the attached program stopped
/// (state `T`, no progress past its opened exit gate) after ferros exits; `SIGCONT` then
/// lets it run to a clean exit.
fn detach_suspended(t: &TestContext, framing: Framing)
{
    use crate::lifecycle::{TIMEOUT, process_state, signal};

    let (mut target, gate) = attach_and_detach(t, framing, "--suspended", "detached_suspended");
    let pid = target.pid().raw();
    std::fs::write(&gate, b"exit\n").expect("open exit gate");
    for sample in 0..6 {
        if sample != 0 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let state = process_state(pid);
        assert!(
            state.starts_with('T'),
            "the detached program is not stopped (state {state:?})"
        );
    }
    assert_eq!(target.try_wait().expect("check target status"), None, "the program ran on");

    signal(pid, "-CONT");
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = target.try_wait().expect("check target status") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "SIGCONT did not resume it: state {}",
            process_state(pid)
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "the resumed program exited with {status}");
}

#[test]
fn json_rpc_detach_suspended_leaves_an_attached_program_stopped()
{
    run(|t| detach_suspended(t, Framing::JsonRpc));
}

#[test]
fn json_lines_detach_suspended_leaves_an_attached_program_stopped()
{
    run(|t| detach_suspended(t, Framing::Lines));
}

/// #534: plain `detach` keeps the default: the attached program runs on and exits once
/// its gate opens, with no `SIGCONT`.
#[test]
fn json_rpc_detach_lets_an_attached_program_run_on()
{
    use crate::lifecycle::TIMEOUT;

    run(|t| {
        let (mut target, gate) = attach_and_detach(t, Framing::JsonRpc, "", "detached");
        std::fs::write(&gate, b"exit\n").expect("open exit gate");
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            if let Some(status) = target.try_wait().expect("check target status") {
                break status;
            }
            assert!(Instant::now() < deadline, "the detached program did not run on");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "the detached program exited with {status}");
    });
}

/// The JSON-RPC error object carries the numeric code, and contract v1's code in `data`.
#[test]
fn json_rpc_parse_error_has_the_standard_code()
{
    run(|t| {
        let mut client = Client::launch(t, Framing::JsonRpc, &fixture!("hello"), &[]);
        client.expect_event("launched");
        client.session.send("not json");
        let line = client.session.next_line();
        let value: Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!(value["id"], Value::Null, "{line}");
        assert_eq!(value["error"]["code"], -32700, "{line}");
        assert_eq!(value["error"]["data"]["code"], "parse_error", "{line}");
        // An invalid request (no method) is -32600 and keeps its id.
        client.session.send(r#"{"jsonrpc":"2.0","id":5}"#);
        let line = client.session.next_line();
        let value: Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!((&value["id"], &value["error"]["code"]), (&json!(5), &json!(-32600)), "{line}");
        // An unknown method is exactly -32601 (Method not found) and keeps its id.
        client
            .session
            .send(r#"{"jsonrpc":"2.0","id":6,"method":"definitely_not_a_command"}"#);
        let line = client.session.next_line();
        let value: Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!((&value["id"], &value["error"]["code"]), (&json!(6), &json!(-32601)), "{line}");
        assert_eq!(value["error"]["data"]["code"], "unknown_command", "{line}");
        // A notification runs and is not answered: the next answer is to the next request.
        client.session.send(r#"{"jsonrpc":"2.0","method":"status"}"#);
        let (kind, _) = client.request("status", "");
        assert_eq!(kind, "status");
        let (status, rest) = client.session.finish();
        assert!(status.success(), "status {status}");
        assert!(rest.is_empty(), "lines after the end of input: {rest:?}");
    });
}

/// The end of stdin releases the process: a launched program that runs is killed and the
/// `exited` it causes is not reported as an event.
#[test]
fn end_of_input_kills_a_running_program()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let mut client = Client::launch(t, Framing::Lines, &fixture, &["1000000"]);
        client.expect_event("launched");
        let (kind, _) = client.request("continue", "");
        assert_eq!(kind, "status");
        let (status, rest) = client.session.finish();
        assert!(status.success(), "status {status}");
        assert!(
            rest.iter()
                .all(|line| !line.contains(r#""event":"exited""#) && !line.contains(r#""kind":"error""#)),
            "{rest:?}"
        );
    });
}

/// #663: `locals` and `print` return stop-scoped `children_handle`s, `expand_value` pages
/// through a `Vec`'s elements (and nested struct fields), and handles from an earlier stop
/// fail with `stale_handle`.
fn expand_value_scenario(t: &TestContext, framing: Framing)
{
    let fixture = fixture!("values_paths");
    let inspect_line = fixture.marker_line("inspect");
    let tree_line = fixture.marker_line("value_tree");
    let mut client = Client::launch(t, framing, &fixture, &[]);

    client.expect_event("launched");
    let (kind, _) = client.request("break", &format!("values_paths.rs:{inspect_line}"));
    assert_eq!(kind, "breakpoint");
    let (kind, _) = client.request("break", &format!("values_paths.rs:{tree_line}"));
    assert_eq!(kind, "breakpoint");

    let (kind, _) = client.request("continue", "");
    assert_eq!(kind, "status");
    let stop = client.expect_event("stopped");
    assert_eq!(stop["location"]["line"], inspect_line, "{stop}");
    let stop1_id = stop["stop"]
        .as_u64()
        .unwrap_or_else(|| panic!("first stop missing stop id: {stop}"));

    // `backtrace` carries the same `stop` id as the stop.
    let (kind, bt) = client.request("backtrace", "2");
    assert_eq!(kind, "backtrace");
    assert_eq!(bt["stop"], stop1_id, "{bt}");

    // `locals` attaches handles to containers (`v`) and leaves scalars (`count`) without one.
    let (kind, locals) = client.request("locals", "");
    assert_eq!(kind, "locals");
    assert_eq!(locals["stop"], stop1_id, "{locals}");
    let vars = locals["variables"].as_array().expect("variables");
    let vec_var = vars
        .iter()
        .find(|var| var["name"] == "v")
        .unwrap_or_else(|| panic!("no local v in {locals}"));
    assert_eq!(vec_var["has_children"], true, "{vec_var}");
    assert!(vec_var.get("older_release_note").is_none(), "removed field: {vec_var}");
    let vec_handle = vec_var["children_handle"]
        .as_u64()
        .unwrap_or_else(|| panic!("v missing children_handle: {vec_var}"));

    let count_var = vars
        .iter()
        .find(|var| var["name"] == "count")
        .unwrap_or_else(|| panic!("no local count in {locals}"));
    assert_eq!(count_var["has_children"], false, "{count_var}");
    assert!(count_var["children_handle"].is_null(), "{count_var}");

    // Expand the whole Vec via text args (`expand_value <handle>`).
    let (kind, page) = client.request("expand_value", &vec_handle.to_string());
    assert_eq!(kind, "value_children");
    assert_eq!(page["stop"], stop1_id, "{page}");
    assert_eq!(page["handle"], vec_handle, "{page}");
    assert_eq!(page["start"], 0, "{page}");
    assert_eq!(page["total"], 4, "{page}");
    let children = page["children"].as_array().expect("children");
    let summary: Vec<(&str, &str)> = children
        .iter()
        .map(|child| {
            assert!(child["scope"].is_null(), "child scope should be null: {child}");
            assert_eq!(child["has_children"], false, "{child}");
            assert!(child["children_handle"].is_null(), "{child}");
            (child["name"].as_str().expect("name"), child["value"].as_str().expect("value"))
        })
        .collect();
    assert_eq!(summary, vec![("[0]", "10"), ("[1]", "20"), ("[2]", "30"), ("[3]", "40")]);

    assert_expand_value_paging_and_stop_checks(&mut client, vec_handle, stop1_id);

    // Advance to the next stop: stop id increases, `locals` carries the new stop id,
    // and handles from the earlier stop (or current handles paired with the old stop id)
    // fail with `stale_handle`.
    let (kind, _) = client.request("continue", "");
    assert_eq!(kind, "status");
    let stop = client.expect_event("stopped");
    assert_eq!(stop["location"]["line"], tree_line, "{stop}");
    let stop2_id = stop["stop"]
        .as_u64()
        .unwrap_or_else(|| panic!("second stop missing stop id: {stop}"));
    assert!(
        stop2_id > stop1_id,
        "consecutive stops must report increasing stop ids: {stop1_id} -> {stop2_id}"
    );

    let (kind, locals2) = client.request("locals", "");
    assert_eq!(kind, "locals");
    assert_eq!(locals2["stop"], stop2_id, "{locals2}");

    let stale_id = client.send("expand_value", &vec_handle.to_string());
    let (code, _message) = client.expect_error(&stale_id);
    assert_eq!(code, "stale_handle");

    assert_nested_inventory_expansion(&mut client, stop1_id, stop2_id);

    let (kind, _) = client.request("quit", "");
    assert_eq!(kind, "quit");
    let (status, rest) = client.session.finish();
    assert!(status.success(), "status {status}");
    assert!(rest.is_empty(), "lines after quit: {rest:?}");
}

/// Paging, structured/text `--stop` validation, and `print` handle expansion at stop 1.
fn assert_expand_value_paging_and_stop_checks(client: &mut Client, vec_handle: u64, stop1_id: u64)
{
    // Paging via text args (`expand_value <handle> 1 2`).
    let (kind, slice) = client.request("expand_value", &format!("{vec_handle} 1 2"));
    assert_eq!(kind, "value_children");
    assert_eq!(slice["start"], 1, "{slice}");
    assert_eq!(slice["total"], 4, "{slice}");
    let slice_values: Vec<&str> = slice["children"]
        .as_array()
        .expect("children")
        .iter()
        .map(|child| child["value"].as_str().expect("value"))
        .collect();
    assert_eq!(slice_values, vec!["20", "30"]);

    // Structured args (`{"handle": ..., "start": 2, "count": 2, "stop": stop1_id}`).
    let id = client.send_structured(
        "expand_value",
        &json!({"handle": vec_handle, "start": 2, "count": 2, "stop": stop1_id}),
    );
    let (kind, structured) = client.expect_response(&id);
    assert_eq!(kind, "value_children");
    assert_eq!(structured["stop"], stop1_id, "{structured}");
    assert_eq!(structured["start"], 2, "{structured}");
    let structured_values: Vec<&str> = structured["children"]
        .as_array()
        .expect("children")
        .iter()
        .map(|child| child["value"].as_str().expect("value"))
        .collect();
    assert_eq!(structured_values, vec!["30", "40"]);

    // Structured `expand_value` with a mismatched `stop` fails with `stale_handle`.
    let bad_stop_id = client.send_structured("expand_value", &json!({"handle": vec_handle, "stop": stop1_id + 1}));
    let (code, _) = client.expect_error(&bad_stop_id);
    assert_eq!(code, "stale_handle");

    // Text `expand_value` with `--stop` also checks the stop generation.
    let (kind, text_stop_page) = client.request("expand_value", &format!("{vec_handle} 0 1 --stop {stop1_id}"));
    assert_eq!(kind, "value_children");
    assert_eq!(text_stop_page["stop"], stop1_id, "{text_stop_page}");
    let bad_text_stop = client.send("expand_value", &format!("{vec_handle} --stop {}", stop1_id + 1));
    let (code, _) = client.expect_error(&bad_text_stop);
    assert_eq!(code, "stale_handle");

    // `print` also returns a usable `children_handle` and the same `stop` id.
    let (kind, printed) = client.request("print", "v");
    assert_eq!(kind, "print");
    assert_eq!(printed["stop"], stop1_id, "{printed}");
    assert_eq!(printed["variable"]["has_children"], true, "{printed}");
    let print_handle = printed["variable"]["children_handle"]
        .as_u64()
        .unwrap_or_else(|| panic!("print v missing children_handle: {printed}"));
    let (kind, print_page) = client.request("expand_value", &format!("{print_handle} 0 1"));
    assert_eq!(kind, "value_children");
    assert_eq!(print_page["stop"], stop1_id, "{print_page}");
    assert_eq!(print_page["children"][0]["value"], "10", "{print_page}");
}

/// Nested expansion at `value_tree`: `inventory` -> `items` -> `[0..3]`.
fn assert_nested_inventory_expansion(client: &mut Client, old_stop: u64, current_stop: u64)
{
    let (kind, inv) = client.request("print", "inventory");
    assert_eq!(kind, "print");
    assert_eq!(inv["stop"], current_stop, "{inv}");
    let inv_handle = inv["variable"]["children_handle"].as_u64().expect("inventory handle");
    // Even a fresh handle fails with `stale_handle` when paired with an old `stop`.
    let old_stop_req = client.send_structured("expand_value", &json!({"handle": inv_handle, "stop": old_stop}));
    let (code, _) = client.expect_error(&old_stop_req);
    assert_eq!(code, "stale_handle");

    let (kind, fields) = client.request("expand_value", &inv_handle.to_string());
    assert_eq!(kind, "value_children");
    assert_eq!(fields["stop"], current_stop, "{fields}");
    let items_field = fields["children"]
        .as_array()
        .expect("fields")
        .iter()
        .find(|field| field["name"] == "items")
        .unwrap_or_else(|| panic!("no items field in {fields}"));
    assert_eq!(items_field["has_children"], true, "{items_field}");
    let items_handle = items_field["children_handle"].as_u64().expect("items handle");
    let (kind, elems) = client.request("expand_value", &items_handle.to_string());
    assert_eq!(kind, "value_children");
    let elem_values: Vec<&str> = elems["children"]
        .as_array()
        .expect("elements")
        .iter()
        .map(|el| el["value"].as_str().expect("value"))
        .collect();
    assert_eq!(elem_values, vec!["1", "2", "3"]);
}

#[test]
fn json_rpc_expands_vec_children_and_rejects_stale_handles()
{
    run(|t| expand_value_scenario(t, Framing::JsonRpc));
}

#[test]
fn json_lines_expands_vec_children_and_rejects_stale_handles()
{
    run(|t| expand_value_scenario(t, Framing::Lines));
}

/// Breakpoint edits by structured `{"id"}` and the payload type each answers with.
const TOGGLES: &[(&str, &str)] = &[
    ("disable", "breakpoint_toggled"),
    ("enable", "breakpoint_toggled"),
    ("delete", "breakpoint_deleted"),
];

/// #664: typed structured arguments (`{"file", "line"}`, `{"address", "length"}`, ...) run
/// the same commands as their CLI strings, and the string form still works beside them.
fn structured_args_scenario(t: &TestContext, framing: Framing)
{
    let fixture = fixture!("loop_counter");
    let tick = fixture.marker_line("tick_body");
    let mut client = Client::launch(t, framing, &fixture, &["1000000"]);
    client.expect_event("launched");

    // `break` with `{"file", "line"}` and a hit condition.
    let id = client.send_structured(
        "break",
        &json!({"file": "loop_counter.rs", "line": tick, "hit_condition": {"op": "equal", "count": 2}}),
    );
    let (kind, data) = client.expect_response(&id);
    assert_eq!(kind, "breakpoint", "{data}");
    assert_eq!(data["id"], 1, "{data}");
    assert_eq!(
        data["location"],
        json!({"kind": "line", "file": "loop_counter.rs", "line": tick}),
        "{data}"
    );
    assert_eq!(data["hit_condition"], json!({"op": "equal", "count": 2}), "{data}");
    assert!(!data["sites"].as_array().expect("sites").is_empty(), "{data}");

    let (kind, _) = client.request("continue", "");
    assert_eq!(kind, "status");
    let stop = client.expect_event("stopped");
    assert_eq!(
        (&stop["breakpoint_id"], &stop["location"]["line"]),
        (&json!(1), &json!(tick)),
        "{stop}"
    );

    // `memory` with `{"address", "length"}` reads what the string form reads.
    let (_, registers) = client.request("registers", "");
    let sp = registers["sp"].as_str().expect("sp").to_owned();
    let id = client.send_structured("memory", &json!({"address": sp, "length": 16}));
    let (kind, structured) = client.expect_response(&id);
    assert_eq!(kind, "memory", "{structured}");
    assert_eq!(
        (&structured["address"], &structured["length"]),
        (&json!(sp), &json!(16)),
        "{structured}"
    );
    let (kind, text) = client.request("memory", &format!("{sp} 16"));
    assert_eq!(kind, "memory");
    assert_eq!(structured, text, "structured and string memory reads differ");
    let address = u64::from_str_radix(sp.trim_start_matches("0x"), 16).expect("hex sp");
    let id = client.send_structured("x", &json!({"address": address, "length": 4}));
    let (_, numeric) = client.expect_response(&id);
    assert_eq!(
        numeric["hex"].as_str(),
        text["hex"].as_str().map(|hex| &hex[..8]),
        "{numeric}"
    );

    // `backtrace` with `{"limit"}`, `print` with `{"path"}`.
    let id = client.send_structured("bt", &json!({"limit": 1}));
    let (kind, backtrace) = client.expect_response(&id);
    assert_eq!(kind, "backtrace");
    assert_eq!(backtrace["frames"].as_array().expect("frames").len(), 1, "{backtrace}");
    let id = client.send_structured("print", &json!({"path": "counter"}));
    let (kind, printed) = client.expect_response(&id);
    assert_eq!(
        (kind.as_str(), &printed["variable"]["name"]),
        ("print", &json!("counter")),
        "{printed}"
    );

    // `disable`, `enable` and `delete` with `{"id"}`.
    for &(command, kind) in TOGGLES {
        let id = client.send_structured(command, &json!({"id": 1}));
        let (got, data) = client.expect_response(&id);
        assert_eq!(got, kind, "{command}: {data}");
    }
    let (_, list) = client.request("breakpoints", "");
    assert_eq!(list["breakpoints"], json!([]), "{list}");

    // A function breakpoint by structured args, then by string: ids keep counting.
    let id = client.send_structured("b", &json!({"function": "ferros_fixture_loop_counter::tick"}));
    let (kind, data) = client.expect_response(&id);
    assert_eq!((kind.as_str(), &data["id"]), ("breakpoint", &json!(2)), "{data}");
    let (kind, data) = client.request("break", &format!("loop_counter.rs:{tick}"));
    assert_eq!((kind.as_str(), &data["id"]), ("breakpoint", &json!(3)), "{data}");

    // An unknown field, a wrong type, and an object for a command without structured args.
    let rejected = vec![
        ("memory", json!({"adress": sp}), "unknown field `adress`"),
        ("break", json!({"file": "loop_counter.rs", "line": "12"}), "invalid type"),
        ("status", json!({"verbose": true}), "takes no structured arguments"),
    ];
    for (command, params, needle) in rejected {
        let id = client.send_structured(command, &params);
        let (code, message) = client.expect_error(&id);
        assert_eq!(code, "invalid_argument", "{command}: {message}");
        assert!(message.contains(needle), "{command}: {message}");
    }

    let (kind, _) = client.request("quit", "");
    assert_eq!(kind, "quit");
    let (status, rest) = client.session.finish();
    assert!(status.success(), "status {status}");
    assert!(rest.is_empty(), "lines after quit: {rest:?}");
}

#[test]
fn json_rpc_takes_structured_arguments()
{
    run(|t| structured_args_scenario(t, Framing::JsonRpc));
}

#[test]
fn json_lines_take_structured_arguments()
{
    run(|t| structured_args_scenario(t, Framing::Lines));
}

/// #781: a process attached mid-run is not at its entry. JSON `status` says
/// `at_entry: false` and `ownership: "attached"`, `run` refuses to restart it, and the
/// text `status` says `stopped by attach`, not `at entry`. A launch still reads as at
/// entry and launched.
#[test]
fn status_after_attach_is_not_at_entry()
{
    run(|t| {
        let (_, gate) = t.scratch_file("ferros-rpc-attach-status", ".gate");
        let gate_path = gate.to_str().expect("UTF-8 gate path").to_owned();
        let target = t.spawn(&fixture!("loop_counter"), &["0", "--exit-gate", &gate_path]);
        let pid = target.pid().raw();

        let mut client = Client::attach(t, Framing::Lines, pid);
        client.expect_event("attached");
        let (kind, data) = client.request("status", "");
        assert_eq!(kind, "status", "{data}");
        assert_eq!(data["state"], "stopped", "{data}");
        assert_eq!(data["at_entry"], false, "{data}");
        assert_eq!(data["ownership"], "attached", "{data}");
        let id = client.send("run", "");
        let (code, message) = client.expect_error(&id);
        assert_eq!(code, "invalid_argument", "{message}");
        assert!(message.contains("already started"), "{message}");
        let (kind, data) = client.request("detach", "");
        assert_eq!(kind, "quit", "{data}");
        let (status, _) = client.session.wait_exit();
        assert!(status.success(), "status {status}");

        let text = JsonSession::attach(t.tag(), &["attach", "-c", "status"], pid);
        let stderr = text.stderr();
        let (status, lines) = text.wait_exit();
        let stdout = lines.join("\n");
        assert!(status.success(), "status {status}; stderr: {stderr}\n{stdout}");
        assert!(stdout.contains("stopped by attach"), "{stdout}");
        assert!(!stdout.contains("at entry"), "{stdout}");

        let mut launched = Client::launch(t, Framing::Lines, &fixture!("hello"), &[]);
        launched.expect_event("launched");
        let (_, data) = launched.request("status", "");
        assert_eq!(data["at_entry"], true, "{data}");
        assert_eq!(data["ownership"], "launched", "{data}");
        let (status, _) = launched.session.finish();
        assert!(status.success(), "status {status}");
    });
}

/// #1081: `tasks` and `async_backtrace` return contract v1 payloads over both JSON-RPC
/// (`ferros rpc`) and interactive JSON-lines (`launch --json`) against a live Tokio
/// fixture.
fn async_tasks_and_backtrace_scenario(t: &TestContext, framing: Framing)
{
    const FIXTURE: &str = "ferros_fixture_async_tokio";
    let fixture = fixture!("async_tokio");
    let task_running = fixture.marker_line("task_running");
    let leaf_line = fixture.marker_line("leaf_await");
    let outer_line = fixture.marker_line("outer_await");
    let mut client = Client::launch(t, framing, &fixture, &["multi"]);
    client.expect_event("launched");

    let (kind, _) = client.request("break", &format!("{}:{task_running}", fixture.source_path().display()));
    assert_eq!(kind, "breakpoint");
    let (kind, _) = client.request("continue", "");
    assert_eq!(kind, "status");
    let stop = client.expect_event("stopped");
    assert_eq!(stop["reason"], "breakpoint", "{stop}");
    let stop_thread = stop["thread_id"].as_u64().expect("stop thread_id");
    let stop_id = stop["stop"].as_u64().expect("stop id");

    let (kind, list) = client.request("tasks", "");
    assert_eq!(kind, "async_tasks_list", "{list}");
    assert_eq!(list["stop"], stop_id, "{list}");
    assert_eq!(list["runtime"], "tokio", "{list}");
    assert!(list.get("diagnostic").is_none(), "no diagnostic expected: {list}");
    let tasks = list["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 5, "three parked, the running one and its spawn: {list}");

    let running = tasks
        .iter()
        .find(|task| task["future"]["function"] == format!("{FIXTURE}::running_task"))
        .unwrap_or_else(|| panic!("running task missing: {list}"));
    assert_eq!(running["state"], "running", "{running}");
    assert_eq!(running["thread_id"], json!(stop_thread), "{running}");
    let running_id = running["id"].as_u64().expect("running task id");

    let parked: Vec<&Value> = tasks
        .iter()
        .filter(|task| task["future"]["function"] == format!("{FIXTURE}::parked_outer"))
        .collect();
    assert_eq!(parked.len(), 3, "three parked tasks: {list}");
    let parked_task = parked[0];
    assert_eq!(parked_task["state"], "idle", "{parked_task}");
    assert_eq!(parked_task["thread_id"], Value::Null, "{parked_task}");
    let parked_id = parked_task["id"].as_u64().expect("parked task id");

    // Structured params for `async_backtrace` on a parked task.
    let id = client.send_structured("async_backtrace", &json!({"task_id": parked_id}));
    let (kind, bt) = client.expect_response(&id);
    assert_eq!(kind, "async_backtrace", "{bt}");
    assert_eq!(bt["task_id"], json!(parked_id), "{bt}");
    let frames = bt["frames"].as_array().expect("frames array");
    assert_eq!(frames.len(), 2, "{bt}");
    assert_eq!(frames[0]["index"], 0, "{bt}");
    assert_eq!(frames[0]["function"], format!("{FIXTURE}::parked_leaf"), "{bt}");
    assert_eq!(frames[0]["state"], json!({"kind": "suspended", "index": 0}), "{bt}");
    assert_eq!(frames[0]["await_location"]["line"], json!(leaf_line), "{bt}");
    assert_eq!(frames[1]["index"], 1, "{bt}");
    assert_eq!(frames[1]["function"], format!("{FIXTURE}::parked_outer"), "{bt}");
    assert_eq!(frames[1]["state"], json!({"kind": "suspended", "index": 0}), "{bt}");
    assert_eq!(frames[1]["await_location"]["line"], json!(outer_line), "{bt}");
    assert_eq!(frames[1]["address"], parked_task["future"]["address"], "{bt}");

    // Text args for `async_backtrace` on the running task.
    let (kind, running_bt) = client.request("async_backtrace", &running_id.to_string());
    assert_eq!(kind, "async_backtrace", "{running_bt}");
    assert_eq!(running_bt["task_id"], json!(running_id), "{running_bt}");
    let running_frames = running_bt["frames"].as_array().expect("running frames");
    assert_eq!(running_frames.len(), 1, "{running_bt}");
    assert_eq!(
        running_frames[0]["function"],
        format!("{FIXTURE}::running_task"),
        "{running_bt}"
    );

    // Unknown task id returns `invalid_argument`.
    let bad = client.send_structured("async_backtrace", &json!({"task_id": u64::MAX}));
    let (code, message) = client.expect_error(&bad);
    assert_eq!(code, "invalid_argument", "{message}");

    let (kind, _) = client.request("quit", "");
    assert_eq!(kind, "quit");
    let (status, rest) = client.session.finish();
    assert!(status.success(), "status {status}");
    assert!(rest.is_empty(), "lines after quit: {rest:?}");
}

#[test]
fn json_rpc_serves_async_tasks_and_backtrace()
{
    run(|t| async_tasks_and_backtrace_scenario(t, Framing::JsonRpc));
}

#[test]
fn json_lines_serve_async_tasks_and_backtrace()
{
    run(|t| async_tasks_and_backtrace_scenario(t, Framing::Lines));
}

/// v1 `stop` fields an agent record leaves out.
const AGENT_ABSENT: &[&str] = &["terminal", "pc", "thread_id", "location", "breakpoint_id"];

/// The fields a resume's `show` adds to a v1 `stop`.
const BUNDLE_FIELDS: &[&str] = &["operands", "frames", "bt_hidden", "locals"];

/// Send a resume asking for `show` in the agent view: structured params over JSON-RPC,
/// the CLI flags over JSON lines, so both forms are covered.
fn resume_with_show(client: &mut Client, command: &str, show: &[&str]) -> Value
{
    let id = match client.framing {
        Framing::JsonRpc => client.send_structured(command, &json!({"show": show, "view": "agent"})),
        Framing::Lines => client.send(command, &format!("--show {} --view agent", show.join(","))),
    };
    let (kind, data) = client.expect_response(&id);
    assert_eq!((kind.as_str(), &data["state"]), ("status", &json!("running")), "{data}");
    client.expect_event("stopped")
}

/// Issue #1272: a resume with `show` brings the stop bundle along in one stopped record;
/// the agent view is compact and its stop-qualified handles work with `expand_value` and
/// `print`; a resume without `show` answers as before.
fn stop_bundle_scenario(t: &TestContext, framing: Framing)
{
    let fixture = fixture!("token_budget");

    // A panic: operands, user frames with the rest counted, and compact locals.
    let mut client = Client::launch(t, framing, &fixture, &["nested-panic"]);
    client.expect_event("launched");
    let (kind, _) = client.request("catch", "panic");
    assert_eq!(kind, "catch");
    let stop = resume_with_show(&mut client, "continue", &["operands", "locals", "bt:4"]);
    assert_eq!(stop["reason"], "panic", "{stop}");
    for absent in AGENT_ABSENT {
        assert!(stop.get(absent).is_none(), "agent stop has {absent}: {stop}");
    }
    assert!(stop["operands"].is_object(), "{stop}");
    let frames = stop["frames"].as_array().expect("frames");
    let functions: Vec<&str> = frames.iter().filter_map(|frame| frame["function"].as_str()).collect();
    assert_eq!(
        functions,
        vec![
            "scenarios::compute_ratio",
            "scenarios::process_record",
            "scenarios::parse_batch",
            "scenarios::run_nested_panic"
        ],
        "{stop}"
    );
    assert!(stop["bt_hidden"]["std"].as_u64().is_some_and(|std| std > 0), "{stop}");
    let divisor = stop["locals"]
        .as_array()
        .expect("locals")
        .iter()
        .find(|row| row["name"] == "divisor")
        .unwrap_or_else(|| panic!("no divisor: {stop}"));
    assert_eq!(divisor, &json!({"name": "divisor", "value": "0", "type": "u32"}), "{stop}");
    let (kind, _) = client.request("quit", "");
    assert_eq!(kind, "quit");
    let (status, _) = client.session.finish();
    assert!(status.success(), "status {status}");

    // A loop hit: line operands, line locals first, `iter` hidden, and handles.
    let line = fixture.marker_line("vec_loop_hit");
    let mut client = Client::launch(t, framing, &fixture, &["vec-invariant"]);
    client.expect_event("launched");
    let (kind, _) = client.request("break", &format!("token_budget/main.rs:{line}"));
    assert_eq!(kind, "breakpoint");
    let stop = resume_with_show(&mut client, "continue", &["operands", "locals"]);
    assert_eq!(stop["breakpoint_id"], 1, "{stop}");
    let operands: Vec<&String> = stop["operands"].as_object().expect("operands").keys().collect();
    assert_eq!(operands, vec!["idx", "running_sum", "violations", "window_max"], "{stop}");
    let locals = stop["locals"].as_array().expect("locals");
    let names: Vec<&str> = locals.iter().filter_map(|row| row["name"].as_str()).collect();
    assert_eq!(
        names[..4].to_vec(),
        vec!["running_sum", "window_max", "violations", "idx"],
        "{stop}"
    );
    assert_eq!(stop["hidden"], json!(["iter"]), "{stop}");
    let items = locals.iter().find(|row| row["name"] == "items").expect("items");
    assert_eq!(items["type"], "Vec<i64>", "{stop}");
    let handle = items["h"].as_str().expect("items handle").to_owned();
    let generation = stop["stop"].as_u64().expect("stop generation");
    assert_eq!(
        handle.split_once('.').map(|(stop, _)| stop),
        Some(generation.to_string().as_str())
    );

    let id = client.send_structured("expand_value", &json!({"handle": handle, "count": 2}));
    let (kind, page) = client.expect_response(&id);
    assert_eq!(kind, "value_children", "{page}");
    assert_eq!(page["children"][0]["value"], "5", "{page}");
    let (kind, printed) = client.request("print", &handle);
    assert_eq!((kind.as_str(), &printed["path"]), ("print", &json!("items")), "{printed}");

    // A resume without `show` answers with the v1 stop and no bundle.
    let (kind, _) = client.request("continue", "");
    assert_eq!(kind, "status");
    let stop = client.expect_event("stopped");
    assert_eq!(stop["terminal"], false, "{stop}");
    assert!(stop["location"].is_object(), "{stop}");
    for absent in BUNDLE_FIELDS {
        assert!(stop.get(absent).is_none(), "v1 stop has {absent}: {stop}");
    }
    // The handle belongs to the earlier stop.
    let id = client.send("expand_value", &handle);
    let (code, _) = client.expect_error(&id);
    assert_eq!(code, "stale_handle");
    let id = client.send("print", &handle);
    let (code, _) = client.expect_error(&id);
    assert_eq!(code, "stale_handle");

    // A bad show item is refused before the program runs.
    let id = client.send("next", "--show registers");
    let (code, message) = client.expect_error(&id);
    assert_eq!(code, "invalid_argument", "{message}");
    let (kind, data) = client.request("status", "");
    assert_eq!((kind.as_str(), &data["state"]), ("status", &json!("stopped")), "{data}");

    let (kind, _) = client.request("quit", "");
    assert_eq!(kind, "quit");
    let (status, rest) = client.session.finish();
    assert!(status.success(), "status {status}");
    assert!(rest.is_empty(), "lines after quit: {rest:?}");
}

#[test]
fn json_rpc_resume_brings_the_stop_bundle()
{
    run(|t| stop_bundle_scenario(t, Framing::JsonRpc));
}

#[test]
fn json_lines_resume_brings_the_stop_bundle()
{
    run(|t| stop_bundle_scenario(t, Framing::Lines));
}

/// Issue #1279: structured RPC `break` accepts `collect` and `where` and emits a
/// `log_report` notification at exit.
#[test]
fn json_rpc_break_collect_emits_log_report()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_progress");
        let mut client = Client::launch(t, Framing::JsonRpc, &fixture, &["12", "--no-sleep"]);
        let _ = client.expect_event("launched");

        let id = client.send_structured(
            "break",
            &json!({
                "file": "loop_counter.rs",
                "line": line,
                "log_message": "{counter}",
                "collect": true,
                "where": "counter == 9",
            }),
        );
        let (kind, bp) = client.expect_response(&id);
        assert_eq!(kind, "breakpoint", "{bp}");
        assert_eq!(bp["collect"], true, "{bp}");
        assert_eq!(bp["collect_where"], "counter == 9", "{bp}");

        let (kind, _) = client.request("continue", "");
        assert_eq!(kind, "status");
        let report = client.expect_event("log_report");
        assert_eq!(report["breakpoint_id"], 1, "{report}");
        assert_eq!(report["hits"], 12, "{report}");
        assert_eq!(report["series"][0]["first"], "1", "{report}");
        assert_eq!(report["series"][0]["last"], "12", "{report}");
        assert_eq!(report["samples"][0]["hit"], 9, "{report}");
        assert_eq!(report["samples"][0]["text"], "9", "{report}");
        let _ = client.expect_event("exited");

        let (kind, _) = client.request("quit", "");
        assert_eq!(kind, "quit");
        let (status, rest) = client.session.finish();
        assert!(status.success(), "status {status}");
        assert!(rest.is_empty(), "lines after quit: {rest:?}");
    });
}

/// Issue #1275: `delta` / `base` resume options and `pin`/`unpin`/`pins` work over both
/// JSON-RPC structured params and JSON-lines CLI flags.
fn delta_and_pins_scenario(t: &TestContext, framing: Framing)
{
    let fixture = fixture!("token_budget");
    let line = fixture.marker_line("step_start");
    let mut client = Client::launch(t, framing, &fixture, &["twenty-line-step"]);
    let _ = client.expect_event("launched");

    let (kind, _) = client.request("break", &format!("token_budget/main.rs:{line}"));
    assert_eq!(kind, "breakpoint");

    let id = match framing {
        Framing::JsonRpc => client.send_structured("pin", &json!({"path": "threshold"})),
        Framing::Lines => client.send("pin", "threshold"),
    };
    let (kind, pin) = client.expect_response(&id);
    assert_eq!(
        (kind.as_str(), &pin["id"], &pin["path"]),
        ("pin", &json!(1), &json!("threshold"))
    );

    // First stop: `first_stop` fallback + full locals + pin.
    let id = match framing {
        Framing::JsonRpc => client.send_structured("continue", &json!({"delta": true, "view": "agent"})),
        Framing::Lines => client.send("continue", "--delta --view agent"),
    };
    let (kind, status_data) = client.expect_response(&id);
    assert_eq!((kind.as_str(), &status_data["state"]), ("status", &json!("running")));
    let first = client.expect_event("stopped");
    assert_eq!(first["delta_fallback"], "first_stop", "{first}");
    assert!(first["locals"].is_array(), "{first}");
    assert_eq!(first["pins"], json!([{"path": "threshold", "value": "250"}]), "{first}");
    let first_stop = first["stop"].as_u64().expect("stop generation");

    // Step: compact agent delta + pin still reported even though unchanged.
    let id = match framing {
        Framing::JsonRpc => client.send_structured("next", &json!({"delta": true, "view": "agent"})),
        Framing::Lines => client.send("next", "--delta --view agent"),
    };
    let _ = client.expect_response(&id);
    let second = client.expect_event("stopped");
    assert_eq!(second["base"], first_stop, "{second}");
    assert_eq!(second["changed"], json!({"acc": "10->13"}), "{second}");
    assert!(
        second["same"].as_array().expect("same").contains(&json!("threshold")),
        "{second}"
    );
    assert_eq!(second["pins"], json!([{"path": "threshold", "value": "250"}]), "{second}");

    // Wrong `base` falls back to full locals with `base_mismatch`.
    let id = match framing {
        Framing::JsonRpc => client.send_structured("next", &json!({"delta": true, "base": 999, "view": "agent"})),
        Framing::Lines => client.send("next", "--delta --base 999 --view agent"),
    };
    let _ = client.expect_response(&id);
    let mismatch = client.expect_event("stopped");
    assert_eq!(mismatch["delta_fallback"], "base_mismatch", "{mismatch}");
    assert!(mismatch["locals"].is_array(), "{mismatch}");

    // Unpin removes the pin.
    let id = match framing {
        Framing::JsonRpc => client.send_structured("unpin", &json!({"id": 1})),
        Framing::Lines => client.send("unpin", "threshold"),
    };
    let (kind, deleted) = client.expect_response(&id);
    assert_eq!((kind.as_str(), &deleted["id"]), ("pin_deleted", &json!(1)));

    let (kind, _) = client.request("quit", "");
    assert_eq!(kind, "quit");
    let (status, rest) = client.session.finish();
    assert!(status.success(), "status {status}");
    assert!(rest.is_empty(), "lines after quit: {rest:?}");
}

#[test]
fn json_rpc_delta_and_pins()
{
    run(|t| delta_and_pins_scenario(t, Framing::JsonRpc));
}

#[test]
fn json_lines_delta_and_pins()
{
    run(|t| delta_and_pins_scenario(t, Framing::Lines));
}

/// Both framings run a program with children to its exit with no stop, and stop at SIGCHLD
/// after `handle SIGCHLD stop` (issue #1391).
#[test]
fn child_exits_stop_only_after_handle_says_so()
{
    run(|t| {
        for framing in [Framing::JsonRpc, Framing::Lines] {
            let mut client = Client::launch(t, framing, &fixture!("child_processes"), &[]);
            client.expect_event("launched");
            client.request("continue", "");
            let exited = client.expect_event("exited");
            assert_eq!(exited["exit_code"], 0, "{framing:?}: {exited}");
            client.request("quit", "");

            let mut client = Client::launch(t, framing, &fixture!("child_processes"), &[]);
            client.expect_event("launched");
            let (kind, data) = client.request("handle", "SIGCHLD stop");
            assert_eq!(kind, "signals");
            assert_eq!(
                data["signals"],
                json!([{"signal": 20, "name": "SIGCHLD", "action": "stop"}]),
                "{data}"
            );
            client.request("continue", "");
            let stop = client.expect_event("stopped");
            assert_eq!((&stop["reason"], &stop["signal"]), (&json!("signal"), &json!(20)), "{stop}");
            client.request("quit", "");
        }
    });
}

/// Issue #1397: a `stopped` event in a source edited after the build carries the
/// `source_stale` notice, in both views, and no field of its own for it.
#[test]
fn json_rpc_marks_an_edited_source_stale()
{
    run(|t| {
        let built = StaleSource::build(t);
        let mut client = Client::launch(t, Framing::JsonRpc, &built.fixture, &[]);
        client.expect_event("launched");
        for (file, marker) in stale_source::STOPS {
            let (kind, data) = client.request("break", &built.location(file, marker));
            assert_eq!(kind, "breakpoint", "{data}");
        }
        built.edit("main.rs", "app");

        let (kind, _) = client.request("continue", "");
        assert_eq!(kind, "status");
        client.expect_event("breakpoint"); // Its library is loaded now.
        let fresh = client.expect_event("stopped");
        assert!(fresh.get("notices").is_none(), "plugin.rs did not change: {fresh}");

        let stale = resume_with_show(&mut client, "continue", &["locals"]);
        let notice = json!([{"code": "source_stale", "message": built.notice("main.rs", "app")}]);
        assert_eq!(stale["notices"], notice, "{stale}");
        let (kind, _) = client.request("quit", "");
        assert_eq!(kind, "quit");
        let (status, _) = client.session.finish();
        assert!(status.success(), "status {status}");
    });
}

/// Issue #1403: a client that attaches gets the `unverified_compiler` notice in the first
/// message after the program's debug information is read, here the `locals` reply, and once.
#[test]
fn json_rpc_attach_marks_an_unverified_compiler_once()
{
    run(|t| {
        for newer in [Newer::Both, Newer::Neither] {
            let built = NewerCompiler::build(t, newer);
            let target = t.spawn(&built.fixture, &["wait"]);
            let mut client = Client::attach(t, Framing::JsonRpc, target.pid().raw());
            let attached = client.expect_event("attached");
            assert!(attached.get("notices").is_none(), "nothing is read yet: {attached}");
            let (kind, _) = client.request("break", &built.location("main.rs", "after_load"));
            assert_eq!(kind, "breakpoint");
            let (_, first) = client.request("locals", "");
            let (_, second) = client.request("locals", "");
            assert!(
                second
                    .get("notices")
                    .is_none_or(|notices| !notices.to_string().contains("unverified")),
                "{second}"
            );
            let unverified: Vec<&Value> = first["notices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|notice| notice["code"] == "unverified_compiler")
                .collect();
            assert_eq!(unverified.len(), usize::from(newer == Newer::Both), "{first}");
            for notice in unverified {
                let message = notice["message"].as_str().expect("a message");
                assert!(message.starts_with(&built.notice_start("app")), "{message}");
            }
            let (kind, _) = client.request("quit", "");
            assert_eq!(kind, "quit");
            drop(target);
        }
    });
}
