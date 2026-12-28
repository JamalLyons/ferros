//! `ferros dap` driven over stdio by a small DAP client, against real fixtures (issue #458).
#![cfg(target_os = "macos")]

use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::newer_compiler::{Newer, NewerCompiler};
use ferros_tests::stale_source::{self, StaleSource};
use ferros_tests::variable_info::VariableInfo;
use ferros_tests::{fixture, golden, transcript};
use serde_json::{Value, json};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (the build can
/// outlast the harness deadline on a cold runner).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// Initialize, launch `hello`, finish configuration: the program's printed line arrives
/// as a stdout `output` event, then `exited` with code 0, then `terminated`.
#[test]
fn launch_hello_reports_output_exit_and_termination()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let mut dap = DapClient::start();

        let initialize = dap.request("initialize", json!({"adapterID": "ferros", "clientID": "ferros-tests"}));
        assert_eq!(initialize["success"], true, "{initialize}");
        assert_eq!(initialize["body"]["supportsConfigurationDoneRequest"], true);
        dap.wait_event("initialized");

        let launch = dap.request(
            "launch",
            json!({"program": hello.path(), "args": [tag.as_str()], "stopOnEntry": false}),
        );
        assert_eq!(launch["success"], true, "{launch}");

        let done = dap.request("configurationDone", Value::Null);
        assert_eq!(done["success"], true, "{done}");

        let output = dap.wait_event("output");
        assert_eq!(output["body"]["category"], "stdout", "{output}");
        assert_eq!(output["body"]["output"], "hello from ferros fixture\n", "{output}");

        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");

        let order: Vec<&str> = dap
            .received()
            .iter()
            .filter_map(|message| message["event"].as_str())
            .filter(|event| ["output", "exited", "terminated"].contains(event))
            .collect();
        assert_eq!(order, ["output", "exited", "terminated"], "{:#?}", dap.received());

        let disconnect = dap.request("disconnect", Value::Null);
        assert_eq!(disconnect["success"], true, "{disconnect}");
        golden::assert_golden("dap/launch_hello.json", &golden::normalize_dap_messages(dap.received()));
    });
}

/// `stopOnEntry` reports the entry stop with a thread `threads` lists; an unknown request
/// fails with a message; `terminate` kills the program and ends the session.
#[test]
fn stop_on_entry_threads_unknown_request_and_terminate()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let mut dap = DapClient::start();

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request(
            "launch",
            json!({"program": hello.path(), "args": [tag.as_str()], "stopOnEntry": true}),
        );
        assert_eq!(launch["success"], true, "{launch}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let stopped = dap.wait_event("stopped");
        assert_eq!(stopped["body"]["reason"], "entry", "{stopped}");
        assert_eq!(stopped["body"]["allThreadsStopped"], true, "{stopped}");
        let thread = stopped["body"]["threadId"].as_i64().expect("a thread id");

        let threads = dap.request("threads", Value::Null);
        let listed: Vec<i64> = threads["body"]["threads"]
            .as_array()
            .expect("a thread list")
            .iter()
            .map(|thread| thread["id"].as_i64().expect("an id"))
            .collect();
        assert!(listed.contains(&thread), "{threads}");

        let unknown = dap.request("frobnicate", Value::Null);
        assert_eq!(unknown["success"], false, "{unknown}");
        assert_eq!(unknown["message"], "unsupported request: frobnicate");

        assert_eq!(dap.request("terminate", Value::Null)["success"], true);
        dap.wait_event("terminated");
        assert!(
            !dap.received().iter().any(|message| message["event"] == "output"),
            "the program never ran: {:#?}",
            dap.received()
        );
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
        golden::assert_golden(
            "dap/stop_on_entry_and_terminate.json",
            &golden::normalize_dap_messages(dap.received()),
        );
    });
}

/// `disconnect` with `terminateDebuggee` (an IDE's Stop button) on a running program:
/// the output it printed reaches the client, then `terminated`, then the response.
#[test]
fn disconnect_terminating_a_running_program_reports_terminated()
{
    run(|t| {
        let tag = t.tag();
        let hot_loop = fixture!("hot_loop");
        let mut dap = DapClient::start();

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request("launch", json!({"program": hot_loop.path(), "args": ["1", tag.as_str()]}));
        assert_eq!(launch["success"], true, "{launch}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");

        let seq = dap.send("disconnect", json!({"terminateDebuggee": true}));
        let disconnect = dap.wait_response(seq);
        assert_eq!(disconnect["success"], true, "{disconnect}");

        let received = dap.received();
        let at = |predicate: &dyn Fn(&Value) -> bool| received.iter().position(predicate);
        let output =
            at(&|m| m["event"] == "output" && m["body"]["output"].as_str().is_some_and(|o| o.starts_with("calls=")));
        let terminated = at(&|m| m["event"] == "terminated");
        let response = at(&|m| m["type"] == "response" && m["request_seq"] == seq);
        assert!(output.is_some(), "the program's output was lost: {received:#?}");
        assert!(terminated.is_some(), "no terminated event: {received:#?}");
        assert!(output < terminated && terminated < response, "{received:#?}");
    });
}

/// #531: `disconnect` with `suspendDebuggee` on an attached, running program stops it,
/// detaches and leaves it stopped: state `T`, no progress past its opened exit gate.
/// `SIGCONT` then lets it run to a clean exit.
#[test]
fn disconnect_with_suspend_debuggee_leaves_an_attached_program_stopped()
{
    use std::time::{Duration, Instant};

    use crate::lifecycle::{TIMEOUT, process_state, signal};

    run(|t| {
        let (_, gate) = t.scratch_file("ferros-dap-suspend", ".gate");
        let gate_path = gate.to_str().expect("UTF-8 gate path").to_owned();
        let mut target = t.spawn(&fixture!("loop_counter"), &["0", "--exit-gate", &gate_path]);
        let pid = target.pid().raw();
        let mut dap = DapClient::start();

        let initialize = dap.request("initialize", json!({"adapterID": "ferros"}));
        assert_eq!(initialize["body"]["supportSuspendDebuggee"], true, "{initialize}");
        let attach = dap.request("attach", json!({"pid": pid}));
        assert_eq!(attach["success"], true, "{attach}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");

        let disconnect = dap.request("disconnect", json!({"suspendDebuggee": true}));
        assert_eq!(disconnect["success"], true, "{disconnect}");
        drop(dap);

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
    });
}

/// #535: `disconnect` with `suspendDebuggee` on a launched, running program leaves it
/// stopped after the adapter exits: the launch put it in a session of its own, so the
/// adapter's exit does not orphan its group and the kernel sends it no `SIGHUP`. It
/// stays in state `T` past its opened exit gate, and `SIGCONT` lets it run on and exit.
#[test]
fn disconnect_with_suspend_debuggee_leaves_a_launched_program_stopped()
{
    use std::time::{Duration, Instant};

    use crate::lifecycle::{TIMEOUT, process_state, signal};

    run(|t| {
        let tag = t.tag();
        let (_, gate) = t.scratch_file("ferros-dap-launch-suspend", ".gate");
        let gate_path = gate.to_str().expect("UTF-8 gate path").to_owned();
        let mut dap = DapClient::start();

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request(
            "launch",
            json!({
                "program": fixture!("loop_counter").path(),
                "args": ["0", "--exit-gate", gate_path, tag.as_str()],
            }),
        );
        assert_eq!(launch["success"], true, "{launch}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");
        let pids = harness::tagged_pids(tag.as_str());
        assert_eq!(pids.len(), 1, "one launched program: {pids:?}");
        let pid = pids[0];

        let disconnect = dap.request("disconnect", json!({"terminateDebuggee": false, "suspendDebuggee": true}));
        assert_eq!(disconnect["success"], true, "{disconnect}");
        // The adapter exits: the program loses its parent.
        drop(dap);

        std::fs::write(&gate, b"exit\n").expect("open exit gate");
        for sample in 0..6 {
            if sample != 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            let state = process_state(pid);
            assert!(
                state.starts_with('T'),
                "the launched program is not stopped after the adapter exited (state {state:?})"
            );
        }

        signal(pid, "-CONT");
        let deadline = Instant::now() + TIMEOUT;
        while !harness::process_is_gone(pid) {
            assert!(
                Instant::now() < deadline,
                "SIGCONT did not resume it: state {}",
                process_state(pid)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

/// #669: the detach policy shared with `detach` in the REPL, `--json` and `ferros rpc`:
/// `disconnect` with `terminateDebuggee: false` releases a launched, running program,
/// which keeps running after the adapter exits and ends on its own once its exit gate
/// opens.
#[test]
fn disconnect_without_terminate_leaves_a_launched_program_running()
{
    use std::time::Duration;

    run(|t| {
        let tag = t.tag();
        let (_, gate) = t.scratch_file("ferros-dap-launch-detach", ".gate");
        let gate_path = gate.to_str().expect("UTF-8 gate path").to_owned();
        let mut dap = DapClient::start();

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request(
            "launch",
            json!({
                "program": fixture!("loop_counter").path(),
                "args": ["0", "--exit-gate", gate_path, tag.as_str()],
            }),
        );
        assert_eq!(launch["success"], true, "{launch}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");
        let pids = harness::tagged_pids(tag.as_str());
        assert_eq!(pids.len(), 1, "one launched program: {pids:?}");
        let pid = pids[0];

        let disconnect = dap.request("disconnect", json!({"terminateDebuggee": false}));
        assert_eq!(disconnect["success"], true, "{disconnect}");
        drop(dap);

        for sample in 0..6 {
            if sample != 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            let state = harness::process_state(pid);
            assert!(
                !state.is_empty() && !state.starts_with('T') && !state.starts_with('Z'),
                "the released program is not running (state {state:?})"
            );
        }
        std::fs::write(&gate, b"exit\n").expect("open exit gate");
        assert!(
            harness::wait_until_gone(pid, Duration::from_secs(5)),
            "the released program did not run on to its end (state {})",
            harness::process_state(pid)
        );
    });
}

/// #609: when detach fails, `disconnect` with `terminateDebuggee: false` answers an error
/// and keeps the session, so the launched program the client asked to keep is not killed
/// on the way out. The program unmaps the page of a function holding a breakpoint, so
/// detach cannot restore that trap. A second `disconnect` that terminates still works.
#[test]
fn failed_detach_keeps_the_debuggee_and_the_session()
{
    use std::time::Duration;

    run(|t| {
        let tag = t.tag();
        let mut dap = DapClient::start();

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request(
            "launch",
            json!({"program": fixture!("soft_faults").path(), "args": ["--unmap-code", tag.as_str()]}),
        );
        assert_eq!(launch["success"], true, "{launch}");
        let set = dap.request("setFunctionBreakpoints", json!({"breakpoints": [{"name": "unmapped_code"}]}));
        assert_eq!(set["body"]["breakpoints"][0]["verified"], true, "{set}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        let output = dap.wait_event("output");
        assert!(
            output["body"]["output"].as_str().is_some_and(|o| o.starts_with("unmapped: ")),
            "{output}"
        );
        let pids = harness::tagged_pids(tag.as_str());
        assert_eq!(pids.len(), 1, "one launched program: {pids:?}");
        let pid = pids[0];

        let disconnect = dap.request("disconnect", json!({"terminateDebuggee": false}));
        assert_eq!(disconnect["success"], false, "{disconnect}");
        assert!(
            !dap.received().iter().any(|message| message["event"] == "terminated"),
            "{:#?}",
            dap.received()
        );
        // A server that ended would release (kill) the program now.
        std::thread::sleep(Duration::from_millis(500));
        assert!(!harness::process_is_gone(pid), "the debuggee was killed");
        let threads = dap.request("threads", Value::Null);
        assert_eq!(threads["success"], true, "the session ended: {threads}");

        let terminate = dap.request("disconnect", json!({"terminateDebuggee": true}));
        assert_eq!(terminate["success"], true, "{terminate}");
        dap.wait_event("terminated");
    });
}

/// A program's children do not stop a DAP session. The launch argument `signals` makes one
/// stop at SIGCHLD, and `handle` in the debug console turns that off again (issue #1391).
#[test]
fn child_exits_stop_only_when_the_launch_asks()
{
    run(|t| {
        for stops in [false, true] {
            let signals = if stops { json!({"SIGCHLD": "stop"}) } else { json!({}) };
            let tag = t.tag();
            let mut dap = DapClient::start();
            assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
            let launch = dap.request(
                "launch",
                json!({
                    "program": fixture!("child_processes").path(),
                    "args": [tag.as_str()],
                    "signals": signals,
                }),
            );
            assert_eq!(launch["success"], true, "{launch}");
            assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
            if stops {
                let stopped = dap.wait_event("stopped");
                assert_eq!(stopped["body"]["text"], "signal 20 (SIGCHLD)", "{stopped}");
                let reply = dap.request("evaluate", json!({"expression": "handle SIGCHLD pass", "context": "repl"}));
                assert_eq!(reply["body"]["result"], "SIGCHLD (20): pass", "{reply}");
                dap.request("continue", json!({"threadId": stopped["body"]["threadId"]}));
            }
            assert_eq!(dap.wait_event("exited")["body"]["exitCode"], 0);
            dap.wait_event("terminated");
            let stopped = dap.received().iter().filter(|message| message["event"] == "stopped").count();
            assert_eq!(stopped, usize::from(stops), "{:#?}", dap.received());
            assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
        }
        let mut dap = DapClient::start();
        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request("launch", json!({"program": "/usr/bin/true", "signals": {"SIGFOO": "stop"}}));
        assert_eq!(launch["success"], false, "{launch}");
        assert!(
            launch["message"].as_str().is_some_and(|text| text.contains("SIGFOO")),
            "{launch}"
        );
        // Requests are strict: a misspelled action is refused, not read as `stop` (issue #1444).
        let launch = dap.request("launch", json!({"program": "/usr/bin/true", "signals": {"SIGCHLD": "Pass"}}));
        assert_eq!(launch["success"], false, "{launch}");
        assert!(
            launch["message"]
                .as_str()
                .is_some_and(|text| text.contains("unknown variant `Pass`")),
            "{launch}"
        );
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// A program that replaces itself stops once, as `exec`, with the new program's name; its
/// breakpoint is verified there. A protected one ends with a console line that says why (#1394).
#[test]
fn a_replaced_program_stops_once_and_a_protected_one_is_explained()
{
    run(|t| {
        let fixture = fixture!("exec_program");
        let hello = fixture!("hello");
        let start = |program: &str, tag: &str| {
            let mut dap = DapClient::start();
            assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
            let launch = dap.request("launch", json!({"program": fixture.path(), "args": ["exec", program, tag]}));
            assert_eq!(launch["success"], true, "{launch}");
            dap
        };

        let path = hello.path().display().to_string();
        // A tag kills its processes when it goes.
        let tag = t.tag();
        let mut dap = start(&path, tag.as_str());
        let set = dap.request(
            "setBreakpoints",
            json!({
                "source": {"path": hello.source_path()},
                "breakpoints": [{"line": hello.marker_line("hello_print")}],
            }),
        );
        assert_eq!(set["body"]["breakpoints"][0]["verified"], false, "{set}");
        let done = dap.request("configurationDone", Value::Null);
        assert_eq!(done["success"], true, "{done}");
        let changed = dap.wait_event("breakpoint");
        assert_eq!(changed["body"]["breakpoint"]["verified"], true, "{changed}");
        let stopped = dap.wait_event("stopped");
        assert_eq!(stopped["body"]["reason"], "exec", "{stopped}");
        assert_eq!(stopped["body"]["text"], format!("new program {path}"), "{stopped}");
        dap.request("continue", json!({"threadId": stopped["body"]["threadId"]}));
        let stopped = dap.wait_event("stopped");
        assert_eq!(stopped["body"]["reason"], "breakpoint", "{stopped}");
        dap.request("continue", json!({"threadId": stopped["body"]["threadId"]}));
        assert_eq!(dap.wait_event("exited")["body"]["exitCode"], 0);
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);

        let mut dap = start("/usr/bin/true", tag.as_str());
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        if !ferros_tests::host_policy::host_enforces_debugging_restrictions() {
            // Nothing is protected on this host: it is followed like any other program.
            let stopped = dap.wait_event("stopped");
            assert_eq!(stopped["body"]["text"], "new program /usr/bin/true", "{stopped}");
            dap.request("continue", json!({"threadId": stopped["body"]["threadId"]}));
            assert_eq!(dap.wait_event("exited")["body"]["exitCode"], 0);
            assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
            return;
        }
        dap.wait_event("terminated");
        assert!(
            dap.received().iter().any(|message| {
                message["body"]["category"] == "console"
                    && message["body"]["output"]
                        .as_str()
                        .is_some_and(|text| text.contains("/usr/bin/true") && text.contains("protects"))
            }),
            "{:#?}",
            dap.received()
        );
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Issue #1397: the debug console says that a stop's source changed after the build, before
/// the `stopped` event, and says nothing about a source that did not.
#[test]
fn an_edited_source_is_noted_on_the_debug_console()
{
    run(|t| {
        let built = StaleSource::build(t);
        let mut dap = DapClient::start();
        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = dap.request("launch", json!({"program": built.fixture.path()}));
        assert_eq!(launch["success"], true, "{launch}");
        for (file, marker) in stale_source::STOPS {
            let location = built.location(file, marker);
            let (path, line) = location.rsplit_once(':').expect("path:line");
            let line: u32 = line.parse().expect("a line");
            let set = dap.request(
                "setBreakpoints",
                json!({"source": {"path": path}, "breakpoints": [{"line": line}]}),
            );
            assert_eq!(set["success"], true, "{set}");
        }
        built.edit("main.rs", "app");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let notes = |dap: &DapClient| -> Vec<Value> {
            dap.received()
                .iter()
                .filter(|message| message["event"] == "output" && message["body"]["category"] == "console")
                .map(|message| message["body"]["output"].clone())
                .collect()
        };
        let stopped = dap.wait_event("stopped");
        assert_eq!(notes(&dap), Vec::<Value>::new(), "plugin.rs did not change");
        let thread = stopped["body"]["threadId"].clone();
        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        dap.wait_event("stopped");
        assert_eq!(notes(&dap), [json!(format!("note: {}\n", built.notice("main.rs", "app")))]);
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Issue #1398: opening the `Locals` scope of a function whose crate has no variable
/// information says so on the debug console, `evaluate` says why it finds no variable, and
/// neither says it of a function that has no variables.
#[test]
fn missing_variable_information_is_noted_on_the_debug_console()
{
    run(|t| {
        for (level, noted) in [("line-tables-only", true), ("2", false)] {
            let built = VariableInfo::build(t, level, "2", &[]);
            let location = built.location("main.rs", "in_nothing");
            let (_, line) = location.rsplit_once(':').expect("file:line");
            let line: u32 = line.parse().expect("a line");
            let mut dap = DapClient::start();
            assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
            let launch = dap.request("launch", json!({"program": built.fixture.path()}));
            assert_eq!(launch["success"], true, "{launch}");
            let set = dap.request(
                "setBreakpoints",
                json!({"source": {"path": built.path("main.rs")}, "breakpoints": [{"line": line}]}),
            );
            assert_eq!(set["success"], true, "{set}");
            assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
            let thread = dap.wait_event("stopped")["body"]["threadId"].clone();
            let stack = dap.request("stackTrace", json!({"threadId": thread, "levels": 1}));
            let frame = stack["body"]["stackFrames"][0]["id"].clone();
            let scopes = dap.request("scopes", json!({"frameId": frame}));
            let locals = scopes["body"]["scopes"][0]["variablesReference"].clone();
            let variables = dap.request("variables", json!({"variablesReference": locals}));
            assert_eq!(variables["body"]["variables"], json!([]), "{variables}");

            let notice = built.notice();
            let evaluated = dap.request("evaluate", json!({"expression": "y", "frameId": frame}));
            let why = if noted { format!(": {notice}") } else { String::new() };
            assert_eq!(
                evaluated["message"],
                format!("no variable or static named 'y' in the frame{why}")
            );
            // The answer to `evaluate` came after the console output of `variables`.
            let notes: Vec<Value> = dap
                .received()
                .iter()
                .filter(|message| message["event"] == "output" && message["body"]["category"] == "console")
                .map(|message| message["body"]["output"].clone())
                .collect();
            let expected = if noted {
                vec![json!(format!("note: {notice}\n"))]
            } else {
                Vec::new()
            };
            assert_eq!(notes, expected, "debug = {level}");
            assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
        }
    });
}

/// Issue #1401: an editor shows what a crash could not access, or that the stack is used up,
/// in the `stopped` event and in `exceptionInfo`.
#[test]
fn a_crash_says_what_went_wrong()
{
    run(|t| {
        let cases = vec![
            (
                fixture!("soft_faults"),
                "--write-low",
                "memory access fault: cannot access address 0x8, where there is no memory",
            ),
            (
                fixture!("crashes"),
                "--overflow-thread",
                "stack overflow: the thread used all of its stack and cannot access address 0x",
            ),
            (
                fixture!("soft_faults"),
                "--jump-null",
                "memory access fault: the program tried to run code at address 0x0, where there is no memory",
            ),
            (fixture!("crashes"), "--abort", "signal 6 (SIGABRT)"),
        ];
        for (fixture, mode, expected) in cases {
            let _ = t.tag();
            let mut dap = DapClient::start();
            assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
            let launch = dap.request("launch", json!({"program": fixture.path(), "args": [mode]}));
            assert_eq!(launch["success"], true, "{launch}");
            assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
            let stopped = dap.wait_event("stopped");
            assert_eq!(stopped["body"]["reason"], "exception", "{stopped}");
            let text = stopped["body"]["text"].as_str().expect("a text");
            assert!(text.starts_with(expected), "{stopped}");
            let info = dap.request("exceptionInfo", json!({"threadId": stopped["body"]["threadId"]}));
            assert_eq!(info["body"]["description"], text, "{info}");
            assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
        }
    });
}

/// Issue #1403: the debug console says once that the program comes from a newer Rust release
/// than the last verified one, though a client reads every stop and its variables.
#[test]
fn an_unverified_compiler_is_noted_once_on_the_debug_console()
{
    run(|t| {
        for newer in [Newer::Both, Newer::Neither] {
            let built = NewerCompiler::build(t, newer);
            let mut dap = DapClient::start();
            assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
            let launch = dap.request("launch", json!({"program": built.fixture.path()}));
            assert_eq!(launch["success"], true, "{launch}");
            for file in ["main.rs", "plugin.rs"] {
                let marker = if file == "main.rs" { "before_load" } else { "in_plugin" };
                let location = built.location(file, marker);
                let (_, line) = location.rsplit_once(':').expect("file:line");
                let line: u32 = line.parse().expect("a line");
                let set = dap.request(
                    "setBreakpoints",
                    json!({"source": {"path": built.path(file)}, "breakpoints": [{"line": line}]}),
                );
                assert_eq!(set["success"], true, "{set}");
            }
            assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
            for stop in 0..2 {
                let thread = dap.wait_event("stopped")["body"]["threadId"].clone();
                let stack = dap.request("stackTrace", json!({"threadId": thread, "levels": 1}));
                let frame = stack["body"]["stackFrames"][0]["id"].clone();
                let scopes = dap.request("scopes", json!({"frameId": frame}));
                let locals = scopes["body"]["scopes"][0]["variablesReference"].clone();
                let variables = dap.request("variables", json!({"variablesReference": locals}));
                assert_eq!(variables["success"], true, "{variables}");
                if stop == 0 {
                    assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
                }
            }
            assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
            let notes: Vec<&str> = dap
                .received()
                .iter()
                .filter(|message| message["event"] == "output" && message["body"]["category"] == "console")
                .filter_map(|message| message["body"]["output"].as_str())
                .collect();
            assert_eq!(notes.len(), usize::from(newer == Newer::Both), "{notes:?}");
            let start = format!("note: {}", built.notice_start("app"));
            assert!(notes.iter().all(|note| note.starts_with(&start)), "{notes:?}");
        }
    });
}
