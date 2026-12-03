//! `ferros dap` driven over stdio by a small DAP client, against real fixtures (issue #458).
#![cfg(target_os = "macos")]

use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};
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
