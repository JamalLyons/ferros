//! `ferros dap`'s "Rust panic" exception breakpoint filter against the `panics` fixture
//! (issue #592): `setExceptionBreakpoints` with `rust-panic` stops the program when it
//! panics, reported as `stopped` with reason `exception` and the panic message, and
//! `exceptionInfo` describes it.
#![cfg(target_os = "macos")]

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

/// `initialize`, checking the panic filter is offered.
fn initialize(dap: &mut DapClient)
{
    let initialize = dap.request("initialize", json!({"adapterID": "ferros"}));
    assert_eq!(initialize["success"], true, "{initialize}");
    assert_eq!(
        initialize["body"]["exceptionBreakpointFilters"],
        json!([{"filter": "rust-panic", "label": "Rust panic"}]),
        "{initialize}"
    );
    assert_eq!(initialize["body"]["supportsExceptionInfoRequest"], true, "{initialize}");
}

fn set_filters(dap: &mut DapClient, filters: &[&str])
{
    let response = dap.request("setExceptionBreakpoints", json!({"filters": filters}));
    assert_eq!(response["success"], true, "{response}");
}

fn launch(dap: &mut DapClient, fixture: &Fixture, args: &[&str])
{
    let launch = dap.request("launch", json!({"program": fixture.path(), "args": args}));
    assert_eq!(launch["success"], true, "{launch}");
    assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
}

/// With the filter on, an uncaught `panic!("boom {}", 7)` stops as an `exception` whose
/// `text` holds the message and whose `description` names the panicking function;
/// `exceptionInfo` describes the panic.
#[test]
fn panic_filter_stops_with_exception_and_message()
{
    run(|t| {
        let tag = t.tag();
        let panics = fixture!("panics");
        let mut dap = DapClient::start();
        initialize(&mut dap);
        set_filters(&mut dap, &["rust-panic"]);
        launch(&mut dap, &panics, &["--formatted", tag.as_str()]);

        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "exception", "{stopped}");
        assert_eq!(stopped["text"], "panic: boom 7", "{stopped}");
        let description = stopped["description"]
            .as_str()
            .unwrap_or_else(|| panic!("no description: {stopped}"));
        assert!(description.contains("trigger_formatted"), "{stopped}");
        let thread = stopped["threadId"].as_i64().expect("a thread id");

        let info = dap.request("exceptionInfo", json!({"threadId": thread}));
        assert_eq!(info["success"], true, "{info}");
        assert_eq!(info["body"]["exceptionId"], "rust-panic", "{info}");
        assert_eq!(info["body"]["description"], "panic: boom 7", "{info}");
        assert_eq!(info["body"]["breakMode"], "always", "{info}");

        assert_eq!(dap.request("terminate", Value::Null)["success"], true);
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Without the filter the panicking program runs to its exit (101) with no `stopped`.
#[test]
fn without_the_filter_a_panic_runs_to_exit()
{
    run(|t| {
        let tag = t.tag();
        let panics = fixture!("panics");
        let mut dap = DapClient::start();
        initialize(&mut dap);
        set_filters(&mut dap, &[]);
        launch(&mut dap, &panics, &["--formatted", tag.as_str()]);

        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 101, "{exited}");
        dap.wait_event("terminated");
        assert!(
            !dap.received().iter().any(|message| message["event"] == "stopped"),
            "{:#?}",
            dap.received()
        );
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Turning the filter off at a panic stop lets the rest of the program run: the second
/// caught panic does not stop, and the program exits 0.
#[test]
fn turning_the_filter_off_at_a_stop_lets_later_panics_run()
{
    run(|t| {
        let tag = t.tag();
        let panics = fixture!("panics");
        let mut dap = DapClient::start();
        initialize(&mut dap);
        set_filters(&mut dap, &["rust-panic"]);
        launch(&mut dap, &panics, &["--caught-twice", tag.as_str()]);

        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "exception", "{stopped}");
        assert_eq!(stopped["text"], "panic: first 1", "{stopped}");
        let thread = stopped["threadId"].as_i64().expect("a thread id");

        set_filters(&mut dap, &[]);
        let unknown = dap.request("setExceptionBreakpoints", json!({"filters": ["cpp-throw"]}));
        assert_eq!(unknown["success"], false, "{unknown}");
        assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);

        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        assert_eq!(
            dap.received().iter().filter(|message| message["event"] == "stopped").count(),
            1,
            "{:#?}",
            dap.received()
        );
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}
