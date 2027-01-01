//! `ferros-mcp` (issue #1069): an MCP client debugs `loop_counter` end to end over stdio.
//!
//! The client initializes, lists the tools, launches the fixture, sets a breakpoint,
//! continues to it, reads the backtrace, locals and a value, steps out, deletes the
//! breakpoint through `command`, runs to the exit (with the program's output) and quits.
#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use ferros_tests::newer_compiler::{Newer, NewerCompiler};
use ferros_tests::question_marks::QuestionMarks;
use ferros_tests::stale_source::StaleSource;
use ferros_tests::transcript::{self, COMMAND_TIMEOUT};
use ferros_tests::variable_info::VariableInfo;
use ferros_tests::{fixture, harness};
use serde_json::{Value, json};

use crate::lifecycle::termination::{assert_runs_to_its_end, breakpoint, spawn_gated, wait_running};
use crate::lifecycle::{TIMEOUT, signal};
use crate::tui::restore::first_child;

/// How long one MCP reply may take (a resume waits for its stop inside the call).
const REPLY_TIMEOUT: Duration = Duration::from_secs(45);

/// Tools the test expects `tools/list` to name.
const TOOLS: &[&str] = &[
    "launch",
    "break",
    "continue",
    "step_out",
    "backtrace",
    "locals",
    "print",
    "expand_value",
    "query",
    "quit",
];

/// An MCP client of one `ferros-mcp` process.
struct Client
{
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
}

impl Client
{
    fn start() -> Self
    {
        let mut child = Command::new(transcript::ferros_mcp_bin())
            .env("FERROS_BIN", transcript::ferros_bin())
            .envs(transcript::isolation())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start ferros-mcp");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next_id: 1,
        }
    }

    fn send(&mut self, message: &Value)
    {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{message}")
            .and_then(|()| stdin.flush())
            .expect("write to ferros-mcp");
    }

    /// Send request `method` and return its `result`, failing on an error reply.
    fn request(&mut self, method: &str, params: &Value) -> Value
    {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let line = self
            .lines
            .recv_timeout(REPLY_TIMEOUT)
            .unwrap_or_else(|err| panic!("no reply to {method} within {REPLY_TIMEOUT:?}: {err}"));
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|err| panic!("not JSON: {err}: {line}"));
        assert_eq!((&reply["jsonrpc"], &reply["id"]), (&json!("2.0"), &json!(id)), "{line}");
        assert!(reply.get("error").is_none(), "{method} failed: {line}");
        reply["result"].clone()
    }

    /// Call tool `name`; returns its raw text, structured result, and `isError`.
    fn call_raw(&mut self, name: &str, arguments: &Value) -> (String, Value, bool)
    {
        let result = self.request("tools/call", &json!({"name": name, "arguments": arguments}));
        let text = result["content"][0]["text"].as_str().expect("text content");
        assert!(!text.contains('\n'), "{name} text content is not single-line JSON: {text}");
        let parsed: Value = serde_json::from_str(text).expect("text content is JSON");
        assert_eq!(parsed, result["structuredContent"], "text and structured content differ");
        (text.to_owned(), parsed, result["isError"].as_bool().expect("isError"))
    }

    /// Call tool `name`; returns its structured result and `isError`.
    fn call(&mut self, name: &str, arguments: &Value) -> (Value, bool)
    {
        let (_, parsed, is_error) = self.call_raw(name, arguments);
        (parsed, is_error)
    }

    /// Call tool `name` and fail if it reports an error.
    fn call_ok(&mut self, name: &str, arguments: &Value) -> Value
    {
        let (value, is_error) = self.call(name, arguments);
        assert!(!is_error, "{name} failed: {value}");
        value
    }
}

impl Drop for Client
{
    fn drop(&mut self)
    {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn an_mcp_client_debugs_a_fixture_through_ferros_mcp()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tick = fixture.marker_line("tick_body");
        let tag = t.tag();
        let mut client = Client::start();

        let init = client.request("initialize", &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        assert_eq!(init["protocolVersion"], "2025-06-18", "{init}");
        assert_eq!(init["serverInfo"]["name"], "ferros-mcp", "{init}");
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

        let list = client.request("tools/list", &json!({}));
        let names: Vec<&str> = list["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for name in TOOLS {
            assert!(names.contains(name), "no {name} tool: {names:?}");
        }

        // A tool before a session tells the client to launch first.
        let (value, is_error) = client.call("locals", &json!({}));
        assert!(is_error, "{value}");

        let program = fixture.path().display().to_string();
        let launched = client.call_ok("launch", &json!({"program": program, "args": ["3", tag.as_str()]}));
        assert!(launched["launched"]["pid"].as_u64().is_some_and(|pid| pid > 0), "{launched}");

        let breakpoint = client.call_ok("break", &json!({"location": format!("loop_counter.rs:{tick}")}));
        assert_eq!(
            (&breakpoint["type"], &breakpoint["data"]["id"]),
            (&json!("breakpoint"), &json!(1)),
            "{breakpoint}"
        );

        // `continue` returns the stop it leads to, with `reason` before `location`.
        let (stop_text, stop, stop_err) = client.call_raw("continue", &json!({}));
        assert!(!stop_err, "continue failed: {stop}");
        let reason_pos = stop_text.find(r#""reason":"#).expect("reason in stop text");
        let location_pos = stop_text.find(r#""location":"#).expect("location in stop text");
        assert!(reason_pos < location_pos, "expected reason before location: {stop_text}");
        let stopped = &stop["stopped"];
        assert_eq!(
            (&stopped["reason"], &stopped["location"]["line"]),
            (&json!("breakpoint"), &json!(tick)),
            "{stop}"
        );

        let backtrace = client.call_ok("backtrace", &json!({"limit": 4}));
        let frames = backtrace["data"]["frames"]
            .as_array()
            .unwrap_or_else(|| panic!("frames: {backtrace}"));
        assert!(frames.len() <= 4, "{backtrace}");
        let innermost = frames[0]["function"].as_str().unwrap_or_default();
        assert!(innermost.ends_with("::tick"), "{backtrace}");

        let (locals_text, locals, locals_err) = client.call_raw("locals", &json!({}));
        assert!(!locals_err, "locals failed: {locals}");
        assert!(
            locals_text.starts_with(r#"{"type":"locals","data":{"frame_index":0,"variables":[{"name":"#),
            "expected compact locals text in ferros rpc key order: {locals_text}"
        );
        let variables = locals["data"]["variables"]
            .as_array()
            .unwrap_or_else(|| panic!("variables: {locals}"));
        assert!(variables.iter().any(|variable| variable["name"] == "counter"), "{locals}");

        let printed = client.call_ok("print", &json!({"expression": "counter"}));
        assert!(printed.to_string().contains("counter"), "{printed}");

        // A Ferros error is a tool error carrying Ferros's own code.
        let (missing, is_error) = client.call("print", &json!({"expression": "no_such_variable"}));
        assert!(is_error, "{missing}");
        assert!(
            missing["error"]["code"].as_str().is_some_and(|code| code != "mcp"),
            "{missing}"
        );

        let finished = client.call_ok("step_out", &json!({}));
        let function = finished["stopped"]["location"]["function"].as_str().unwrap_or_default();
        assert!(function.ends_with("::main"), "{finished}");

        let deleted = client.call_ok("command", &json!({"command": "delete", "args": "1"}));
        assert_eq!(deleted["type"], "breakpoint_deleted", "{deleted}");

        // Run to the end: the exit and the program's output come back.
        let exited = client.call_ok("continue", &json!({"timeout_ms": COMMAND_TIMEOUT.as_millis()}));
        assert!(exited.get("exited").is_some(), "{exited}");
        let output = exited["program_output"].as_str().unwrap_or_default();
        assert!(output.contains("final count: 3"), "{exited}");

        let quit = client.call_ok("quit", &json!({}));
        assert_eq!(quit["type"], "quit", "{quit}");

        drop(client.stdin.take());
        let status = client.child.wait().expect("wait for ferros-mcp");
        assert!(status.success(), "ferros-mcp exited with {status}");
    });
}

/// Issue #1260: `ferros-mcp` exposes `expand_value` which defaults to 16 children and
/// accepts explicit `start` and `count` up to 4096.
#[test]
fn an_mcp_client_expands_values_in_pages()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let tree_line = fixture.marker_line("value_tree");
        let tag = t.tag();
        let mut client = Client::start();

        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

        let program = fixture.path().display().to_string();
        client.call_ok("launch", &json!({"program": program, "args": [tag.as_str()]}));
        client.call_ok("break", &json!({"location": format!("values_paths.rs:{tree_line}")}));
        client.call_ok("continue", &json!({}));

        let printed = client.call_ok("print", &json!({"expression": "big_hash"}));
        let handle = printed["data"]["variable"]["children_handle"]
            .as_u64()
            .unwrap_or_else(|| panic!("big_hash missing children_handle: {printed}"));

        // Omitted start/count: defaults to 16 children and keeps total.
        let page = client.call_ok("expand_value", &json!({"handle": handle}));
        assert_eq!(page["type"], "value_children", "{page}");
        assert_eq!(page["data"]["start"], 0, "{page}");
        assert_eq!(page["data"]["total"], 70_000, "{page}");
        assert_eq!(page["data"]["children"].as_array().expect("children").len(), 16, "{page}");

        // Explicit start and count.
        let next_page = client.call_ok("expand_value", &json!({"handle": handle, "start": 16, "count": 4}));
        assert_eq!(next_page["type"], "value_children", "{next_page}");
        assert_eq!(next_page["data"]["start"], 16, "{next_page}");
        assert_eq!(next_page["data"]["total"], 70_000, "{next_page}");
        assert_eq!(
            next_page["data"]["children"].as_array().expect("children").len(),
            4,
            "{next_page}"
        );

        // Explicit count up to 4096.
        let full = client.call_ok("expand_value", &json!({"handle": handle, "start": 0, "count": 4096}));
        assert_eq!(full["type"], "value_children", "{full}");
        assert_eq!(full["data"]["children"].as_array().expect("children").len(), 4096);

        client.call_ok("quit", &json!({}));
        drop(client.stdin.take());
        let status = client.child.wait().expect("wait for ferros-mcp");
        assert!(status.success(), "ferros-mcp exited with {status}");
    });
}

/// Issue #1272: resume tools bring the stopped line's operands and the locals by
/// default, the agent view on request, and `expand_value` takes its stop-qualified
/// handles.
#[test]
fn mcp_resume_tools_bring_the_stop_bundle()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|_| {
        let fixture = fixture!("token_budget");
        let line = fixture.marker_line("vec_loop_hit");
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

        let program = fixture.path().display().to_string();
        client.call_ok("launch", &json!({"program": program, "args": ["vec-invariant"]}));
        client.call_ok("break", &json!({"location": format!("token_budget/main.rs:{line}")}));

        // The default: the v1 stop with operands and locals.
        let stop = client.call_ok("continue", &json!({}));
        let stopped = &stop["stopped"];
        assert_eq!(stopped["location"]["line"], line, "{stop}");
        let operands: Vec<&str> = stopped["operands"]
            .as_array()
            .unwrap_or_else(|| panic!("operands: {stop}"))
            .iter()
            .filter_map(|operand| operand["name"].as_str())
            .collect();
        assert_eq!(operands, vec!["idx", "running_sum", "window_max", "violations"], "{stop}");
        let locals = stopped["locals"].as_array().unwrap_or_else(|| panic!("locals: {stop}"));
        assert!(locals.iter().any(|local| local["name"] == "items"), "{stop}");
        assert!(stopped.get("frames").is_none(), "{stop}");

        // The agent view with locals only, and its handle.
        let stop = client.call_ok("continue", &json!({"show": ["locals"], "view": "agent"}));
        let stopped = &stop["stopped"];
        assert!(stopped.get("terminal").is_none(), "{stop}");
        assert!(stopped.get("operands").is_none(), "{stop}");
        let items = stopped["locals"]
            .as_array()
            .unwrap_or_else(|| panic!("locals: {stop}"))
            .iter()
            .find(|local| local["name"] == "items")
            .unwrap_or_else(|| panic!("items: {stop}"));
        let handle = items["h"].as_str().unwrap_or_else(|| panic!("h: {stop}"));
        let page = client.call_ok("expand_value", &json!({"handle": handle, "count": 2}));
        assert_eq!(page["type"], "value_children", "{page}");
        assert_eq!(page["data"]["children"].as_array().map(Vec::len), Some(2), "{page}");

        // `show: []` is the stop alone.
        let stop = client.call_ok("continue", &json!({"show": []}));
        assert!(stop["stopped"].get("locals").is_none(), "{stop}");
        assert!(stop["stopped"].get("operands").is_none(), "{stop}");

        client.call_ok("quit", &json!({}));
        drop(client.stdin.take());
        let status = client.child.wait().expect("wait for ferros-mcp");
        assert!(status.success(), "ferros-mcp exited with {status}");
    });
}

/// Issue #1279: MCP `break` accepts `log_message`, `collect`, and `where`, returning
/// the aggregated `log_reports` on the next stop or exit.
#[test]
fn mcp_break_collect_returns_log_report_on_exit()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_progress");
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

        let program = fixture.path().display().to_string();
        client.call_ok(
            "launch",
            &json!({"program": program, "args": ["10", "--no-sleep", t.tag().as_str()]}),
        );
        let bp = client.call_ok(
            "break",
            &json!({
                "location": format!("loop_counter.rs:{line}"),
                "log_message": "{counter}",
                "collect": true,
                "where": "counter == 7",
            }),
        );
        assert_eq!(bp["data"]["collect"], true, "{bp}");
        assert_eq!(bp["data"]["collect_where"], "counter == 7", "{bp}");

        let done = client.call_ok("continue", &json!({}));
        assert_eq!(done["exited"]["reason"], "exited", "{done}");
        let reports = done["log_reports"]
            .as_array()
            .unwrap_or_else(|| panic!("expected log_reports: {done}"));
        assert_eq!(reports.len(), 1, "{done}");
        assert_eq!(reports[0]["hits"], 10, "{done}");
        assert_eq!(reports[0]["series"][0]["first"], "1", "{done}");
        assert_eq!(reports[0]["series"][0]["last"], "10", "{done}");
        assert_eq!(reports[0]["samples"][0]["hit"], 7, "{done}");
        assert_eq!(reports[0]["samples"][0]["text"], "7", "{done}");

        drop(client.stdin.take());
        let status = client.child.wait().expect("wait for ferros-mcp");
        assert!(status.success(), "ferros-mcp exited with {status}");
    });
}

/// Issue #1277: `ferros-mcp` exposes `query`, which filters a 3,000-entry map in the
/// debugger and answers with the matching entries and the map's total.
#[test]
fn an_mcp_client_queries_a_map_without_printing_it()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let fixture = fixture!("values_maps");
        let tag = t.tag();
        let mut client = Client::start();

        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

        let program = fixture.path().display().to_string();
        client.call_ok("launch", &json!({"program": program, "args": [tag.as_str()]}));
        client.call_ok(
            "break",
            &json!({"location": format!("values_maps.rs:{}", fixture.marker_line("inspect"))}),
        );
        client.call_ok("continue", &json!({}));

        let found = client.call_ok("query", &json!({"query": "m | where is Err"}));
        assert_eq!(found["type"], "query", "{found}");
        assert_eq!(found["data"]["total"], 3000, "{found}");
        assert_eq!(
            found["data"]["answer"]["nodes"].as_array().expect("nodes").len(),
            4,
            "{found}"
        );

        client.call_ok("quit", &json!({}));
        drop(client.stdin.take());
        let status = client.child.wait().expect("wait for ferros-mcp");
        assert!(status.success(), "ferros-mcp exited with {status}");
    });
}

/// Issue #1275: MCP resume tools accept `delta` and `base`, and `pin`/`unpin`/`pins`
/// work through `command` with pinned expressions reported on every stop.
#[test]
fn mcp_resume_tools_support_delta_and_pins()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|_| {
        let fixture = fixture!("token_budget");
        let line = fixture.marker_line("step_start");
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

        let program = fixture.path().display().to_string();
        client.call_ok("launch", &json!({"program": program, "args": ["twenty-line-step"]}));
        client.call_ok("break", &json!({"location": format!("token_budget/main.rs:{line}")}));

        let pin = client.call_ok("command", &json!({"command": "pin", "args": "threshold"}));
        assert_eq!(pin["type"], "pin", "{pin}");

        // First stop with `delta: true` returns `first_stop` + full `locals` + `pins`.
        let first = client.call_ok("continue", &json!({"delta": true, "view": "agent"}));
        let stopped = &first["stopped"];
        assert_eq!(stopped["delta_fallback"], "first_stop", "{first}");
        assert!(stopped["locals"].is_array(), "{first}");
        assert_eq!(stopped["pins"], json!([{"path": "threshold", "value": "250"}]), "{first}");
        let first_stop = stopped["stop"].as_u64().expect("first stop");

        // Next step with `delta: true` reports only `acc` in `changed`, rest in `same`, plus `pins`.
        let second = client.call_ok("step_over", &json!({"delta": true, "view": "agent"}));
        let stopped2 = &second["stopped"];
        assert_eq!(stopped2["base"], first_stop, "{second}");
        assert_eq!(stopped2["changed"], json!({"acc": "10->13"}), "{second}");
        assert!(
            stopped2["same"].as_array().expect("same").contains(&json!("threshold")),
            "{second}"
        );
        assert_eq!(stopped2["pins"], json!([{"path": "threshold", "value": "250"}]), "{second}");
        assert!(stopped2.get("locals").is_none(), "{second}");

        // Base mismatch returns full locals with `base_mismatch`.
        let mismatch = client.call_ok("step_over", &json!({"delta": true, "base": 999, "view": "agent"}));
        assert_eq!(mismatch["stopped"]["delta_fallback"], "base_mismatch", "{mismatch}");
        assert!(mismatch["stopped"]["locals"].is_array(), "{mismatch}");

        client.call_ok("quit", &json!({}));
        drop(client.stdin.take());
        let status = client.child.wait().expect("wait for ferros-mcp");
        assert!(status.success(), "ferros-mcp exited with {status}");
    });
}

/// Issue #1438: `ferros-mcp` does not catch `SIGTERM`. Its death closes the stdin of its
/// `ferros rpc` child, which then releases the program as `quit` does: an attached one runs on
/// with no trap left in it, whether it ran or was stopped at a breakpoint.
/// Issue #1534: `catch err` through the `command` tool: a stop that `continue` brings, and the
/// recorded errors after the program has exited.
#[test]
fn an_mcp_client_sees_the_errors_a_program_passed_up()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let path = program.fixture.path().display().to_string();
        let tag = t.tag();
        let mut client = Client::start();
        client.request("initialize", &json!({"protocolVersion": "2025-06-18", "capabilities": {}}));
        client.call_ok("launch", &json!({"program": path, "args": ["steps", tag.as_str()]}));
        let set = client.call_ok("command", &json!({"command": "catch", "args": "err on"}));
        assert_eq!(set["data"]["err"], "on", "{set}");
        let stop = client.call_ok("continue", &json!({"view": "agent"}));
        assert_eq!(
            (&stop["stopped"]["reason"], &stop["stopped"]["detail"]),
            (&json!("error_propagated"), &json!("app::Low(5)")),
            "{stop}"
        );
        client.call_ok("command", &json!({"command": "kill"}));
        client.call_ok("command", &json!({"command": "run"}));
        client.call_ok("command", &json!({"command": "catch", "args": "err record"}));
        let exit = client.call_ok("continue", &json!({}));
        assert!(exit.to_string().contains("exited"), "{exit}");
        let chains = client.call_ok("command", &json!({"command": "catch", "args": "err chains"}));
        assert_eq!(
            (&chains["type"], &chains["data"]["total"]),
            (&json!("error_chains"), &json!(1)),
            "{chains}"
        );
        let first = &chains["data"]["chains"][0]["error_chain"][0];
        assert_eq!(
            (&first["error"], &first["frames"][0]["function"]),
            (&json!("app::Low(5)"), &json!("app::read"))
        );
    });
}

#[test]
fn an_attached_program_survives_sigterm_to_ferros_mcp()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        for stopped in [false, true] {
            let (mut target, gate) = spawn_gated(t, &fixture);
            let mut client = Client::start();
            client.request(
                "initialize",
                &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
            );
            client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
            client.call_ok("attach", &json!({"pid": target.pid().raw()}));
            client.call_ok("break", &json!({"location": breakpoint(&fixture)}));
            // The program waits at its gate, so this returns with it running.
            let running = client.call_ok("continue", &json!({"timeout_ms": 100}));
            assert_eq!(running["state"], "running", "{running}");
            if stopped {
                std::fs::write(&gate, b"exit\n").expect("open exit gate");
                let stop = client.call_ok("wait", &json!({}));
                assert_eq!(stop["stopped"]["reason"], "breakpoint", "{stop}");
            } else {
                wait_running(target.pid());
            }

            let rpc = first_child(client.child.id());
            signal(client.child.id(), "-TERM");
            let status = client.child.wait().expect("wait for ferros-mcp");
            assert_eq!(status.signal(), Some(15), "stopped: {stopped}: {status}");
            // Until it is gone it may be the program's parent, and the test cannot wait for it.
            assert!(
                harness::wait_until_gone(rpc, TIMEOUT),
                "stopped: {stopped}: ferros rpc {rpc} outlived ferros-mcp"
            );
            assert_runs_to_its_end(&mut target, &gate, &format!("stopped: {stopped}"));
        }
    });
}

/// Issue #1397: the `source_stale` notice reaches an MCP client in both views.
#[test]
fn an_mcp_client_sees_that_the_source_changed()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let built = StaleSource::build(t);
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        let breakpoint = json!({"location": built.location("main.rs", "in_main")});
        built.edit("main.rs", "app");
        let notice = json!([{"code": "source_stale", "message": built.notice("main.rs", "app")}]);

        let program = built.path("app");
        client.call_ok("launch", &json!({"program": program}));
        client.call_ok("break", &breakpoint);
        let stop = client.call_ok("continue", &json!({}));
        assert_eq!(stop["stopped"]["notices"], notice, "{stop}");
        client.call_ok("quit", &json!({}));

        client.call_ok("launch", &json!({"program": program}));
        client.call_ok("break", &breakpoint);
        let stop = client.call_ok("continue", &json!({"view": "agent"}));
        assert_eq!(stop["stopped"]["notices"], notice, "{stop}");
        client.call_ok("quit", &json!({}));
    });
}

/// Issue #1398: the `no_variable_info` notice reaches an MCP client with `locals`.
#[test]
fn an_mcp_client_sees_that_the_build_has_no_variable_information()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let built = VariableInfo::build(t, "line-tables-only", "2", &[]);
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client.call_ok("launch", &json!({"program": built.fixture.path()}));
        client.call_ok("break", &json!({"location": built.location("main.rs", "in_work")}));
        client.call_ok("continue", &json!({}));
        let locals = client.call_ok("locals", &json!({}));
        assert_eq!(
            locals["data"]["notices"],
            json!([{"code": "no_variable_info", "message": built.notice()}]),
            "{locals}"
        );
        client.call_ok("quit", &json!({}));
    });
}

/// Issue #1401: an MCP client gets the address a crash could not access and is told of a
/// stack overflow, in both views.
#[test]
fn an_mcp_client_sees_why_the_program_crashed()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|_t| {
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        for view in ["v1", "agent"] {
            client.call_ok(
                "launch",
                &json!({"program": fixture!("soft_faults").path(), "args": ["--write-low"]}),
            );
            let stop = client.call_ok("continue", &json!({"view": view}));
            assert_eq!(stop["stopped"]["fault_address"], "0x8", "{stop}");
            assert_eq!(stop["stopped"]["fault_cause"], "unmapped", "{stop}");
            assert!(stop["stopped"].get("stack_overflow").is_none(), "{stop}");
            client.call_ok("quit", &json!({}));

            // Both views have the two addresses to compare after a call through a bad pointer.
            let faults = fixture!("soft_faults");
            client.call_ok("launch", &json!({"program": faults.path(), "args": ["--jump-null"]}));
            let stop = client.call_ok("continue", &json!({"view": view}));
            assert_eq!(stop["stopped"]["fault_address"], "0x0", "{stop}");
            assert_eq!(stop["stopped"]["pc"], "0x0", "{stop}");
            client.call_ok("quit", &json!({}));

            client.call_ok(
                "launch",
                &json!({"program": fixture!("crashes").path(), "args": ["--overflow"]}),
            );
            let stop = client.call_ok("continue", &json!({"view": view}));
            assert_eq!(stop["stopped"]["stack_overflow"], true, "{stop}");
            client.call_ok("quit", &json!({}));

            client.call_ok("launch", &json!({"program": fixture!("crashes").path(), "args": ["--abort"]}));
            let stop = client.call_ok("continue", &json!({"view": view}));
            assert_eq!(stop["stopped"]["signal_name"], "SIGABRT", "{stop}");
            client.call_ok("quit", &json!({}));
        }
    });
}

/// Issue #1403: the `unverified_compiler` notice reaches an MCP client with the first stop.
#[test]
fn an_mcp_client_sees_that_the_compiler_is_unverified()
{
    let _ = transcript::ferros_bin();
    let _ = transcript::ferros_mcp_bin();
    harness::run(|t| {
        let built = NewerCompiler::build(t, Newer::Both);
        let mut client = Client::start();
        client.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ferros-tests", "version": "0"}}),
        );
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client.call_ok("launch", &json!({"program": built.fixture.path()}));
        client.call_ok("break", &json!({"location": built.location("main.rs", "before_load")}));
        let stop = client.call_ok("continue", &json!({"view": "agent"}));
        let notice = &stop["stopped"]["notices"][0];
        assert_eq!(notice["code"], "unverified_compiler", "{stop}");
        let message = notice["message"].as_str().unwrap_or_default();
        assert!(message.starts_with(&built.notice_start("app")), "{stop}");
        client.call_ok("quit", &json!({}));
    });
}
