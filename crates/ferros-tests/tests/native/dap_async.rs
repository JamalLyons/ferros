//! `ferros dap` async task support on a real Tokio fixture (issue #1082): parked Tokio
//! tasks appear as separate DAP threads with disjoint IDs, await-aware `stackTrace`,
//! `scopes` and `variables` (upvars and suspension-point locals), `evaluate`, and
//! stop-scoped handle invalidation on resume.
#![cfg(target_os = "macos")]

use std::collections::{BTreeSet, HashSet};

use ferros_tests::dap_client::DapClient;
use ferros_tests::fixture::Fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};
use serde_json::{Value, json};

const FIXTURE: &str = "ferros_fixture_async_tokio";

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// The response body to `command`, asserting it succeeded.
fn ok(dap: &mut DapClient, command: &str, arguments: Value) -> Value
{
    let response = dap.request(command, arguments);
    assert_eq!(response["success"], true, "{command}: {response}");
    response["body"].clone()
}

/// The error message of a failed `command`.
fn err(dap: &mut DapClient, command: &str, arguments: Value) -> String
{
    let response = dap.request(command, arguments);
    assert_eq!(response["success"], false, "{command} should have failed: {response}");
    response["message"].as_str().expect("error message").to_owned()
}

/// Launch `async_tokio` with `args` and stop at `task_running`; returns the stopped OS thread id.
fn stop_in_running_task(dap: &mut DapClient, fixture: &Fixture, args: &[&str]) -> i64
{
    ok(dap, "initialize", json!({"adapterID": "ferros"}));
    let source = fixture.source_path().to_str().expect("utf-8 path").to_owned();
    ok(
        dap,
        "setBreakpoints",
        json!({"source": {"path": source}, "breakpoints": [{"line": fixture.marker_line("task_running")}]}),
    );
    ok(dap, "launch", json!({"program": fixture.path(), "args": args}));
    ok(dap, "configurationDone", Value::Null);
    let stopped = dap.wait_event("stopped")["body"].clone();
    assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
    stopped["threadId"].as_i64().expect("a thread id")
}

/// Return all DAP threads matching a substring in their name.
fn threads_matching(threads: &[Value], needle: &str) -> Vec<Value>
{
    threads
        .iter()
        .filter(|thread| thread["name"].as_str().is_some_and(|name| name.contains(needle)))
        .cloned()
        .collect()
}

fn scope<'a>(scopes: &'a Value, name: &str) -> &'a Value
{
    scopes["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .find(|scope| scope["name"] == name)
        .unwrap_or_else(|| panic!("no {name} scope: {scopes}"))
}

#[test]
fn dap_threads_lists_os_threads_and_parked_tokio_tasks_with_disjoint_ids()
{
    run(|_t| {
        let fixture = fixture!("async_tokio");
        let mut dap = DapClient::start();
        let stopped_os_thread = stop_in_running_task(&mut dap, &fixture, &[]);

        let body = ok(&mut dap, "threads", Value::Null);
        let threads = body["threads"].as_array().expect("threads array");

        // All DAP thread IDs are unique (no collision between OS threads and parked tasks).
        let ids: Vec<i64> = threads
            .iter()
            .map(|thread| thread["id"].as_i64().expect("thread id"))
            .collect();
        let unique: HashSet<i64> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate thread ids in {threads:#?}");

        // The stopped OS thread is present.
        assert!(
            unique.contains(&stopped_os_thread),
            "stopped OS thread {stopped_os_thread} missing from {threads:#?}"
        );

        // The 3 parked_outer tasks appear as readable DAP threads.
        let parked = threads_matching(threads, &format!("{FIXTURE}::parked_outer"));
        assert_eq!(parked.len(), 3, "expected 3 parked_outer tasks in {threads:#?}");
        for task in &parked {
            let name = task["name"].as_str().expect("task name");
            assert!(name.starts_with("task #"), "unexpected task label: {name}");
            assert!(name.contains("[idle]"), "expected [idle] state in label: {name}");
            assert_ne!(
                task["id"].as_i64(),
                Some(stopped_os_thread),
                "parked task id collided with OS thread"
            );
        }

        // The running task is polled on the stopped OS thread, not duplicated as a parked task thread.
        let running = threads_matching(threads, &format!("{FIXTURE}::running_task"));
        assert!(
            running.is_empty(),
            "running_task should not be listed as a parked task thread: {running:#?}"
        );

        // Repeated `threads` in the same stop returns identical DAP ids for the parked tasks.
        let second = ok(&mut dap, "threads", Value::Null);
        let second_parked: Vec<i64> = threads_matching(
            second["threads"].as_array().expect("threads"),
            &format!("{FIXTURE}::parked_outer"),
        )
        .iter()
        .map(|task| task["id"].as_i64().expect("task id"))
        .collect();
        let first_parked: Vec<i64> = parked.iter().map(|task| task["id"].as_i64().expect("task id")).collect();
        assert_eq!(
            first_parked, second_parked,
            "parked task thread ids must stay stable within one stop"
        );

        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });
}

/// Inspect one parked `parked_outer` task via `stackTrace`, `scopes`, `variables`, and
/// `evaluate`, returning the task's `scaled` local value.
fn inspect_parked_task(dap: &mut DapClient, task_tid: i64, leaf_line: i64, outer_line: i64) -> u32
{
    // Full await-aware stack trace.
    let trace = ok(dap, "stackTrace", json!({"threadId": task_tid}));
    assert_eq!(trace["totalFrames"], 2, "two-deep async chain: {trace}");
    let frames = trace["stackFrames"].as_array().expect("stackFrames");
    assert_eq!(frames.len(), 2, "{trace}");

    let leaf = &frames[0];
    assert_eq!(leaf["name"], format!("{FIXTURE}::parked_leaf"), "{leaf}");
    assert_eq!(leaf["line"], leaf_line, "{leaf}");
    assert!(
        leaf["source"]["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("/fixtures/async_tokio/main.rs")),
        "{leaf}"
    );
    assert_eq!(leaf["source"]["name"], "main.rs", "{leaf}");

    let outer = &frames[1];
    assert_eq!(outer["name"], format!("{FIXTURE}::parked_outer"), "{outer}");
    assert_eq!(outer["line"], outer_line, "{outer}");

    // Paging works on async stack traces.
    let paged = ok(dap, "stackTrace", json!({"threadId": task_tid, "startFrame": 1, "levels": 1}));
    assert_eq!(paged["totalFrames"], 2, "{paged}");
    assert_eq!(paged["stackFrames"].as_array().expect("stackFrames").len(), 1);
    assert_eq!(paged["stackFrames"][0]["name"], format!("{FIXTURE}::parked_outer"));

    // Scopes on the async leaf frame: Locals and Statics, no Registers.
    let leaf_frame_id = leaf["id"].as_i64().expect("leaf frameId");
    let scopes = ok(dap, "scopes", json!({"frameId": leaf_frame_id}));
    let scope_names: Vec<&str> = scopes["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .map(|s| s["name"].as_str().expect("scope name"))
        .collect();
    assert_eq!(scope_names, ["Locals", "Statics"], "{scopes}");
    let locals_scope = scope(&scopes, "Locals");
    assert_eq!(locals_scope["presentationHint"], "locals");
    assert_eq!(locals_scope["expensive"], false);

    // Variables in Locals include captured upvars (`index`) and active suspension-point locals (`scaled`).
    let locals_ref = locals_scope["variablesReference"].as_i64().expect("locals ref");
    let locals = ok(dap, "variables", json!({"variablesReference": locals_ref}))["variables"]
        .as_array()
        .expect("variables")
        .clone();
    let index_entry = locals
        .iter()
        .find(|var| var["name"] == "index")
        .unwrap_or_else(|| panic!("no `index` upvar in {locals:#?}"));
    let task_index: u32 = index_entry["value"]
        .as_str()
        .expect("index value")
        .parse()
        .expect("u32 index");
    let scaled = locals
        .iter()
        .find(|var| var["name"] == "scaled")
        .unwrap_or_else(|| panic!("no `scaled` local in {locals:#?}"));
    let scaled_val: u32 = scaled["value"].as_str().expect("scaled value").parse().expect("u32 scaled");
    assert_eq!(scaled_val, task_index * 10, "scaled should equal index * 10: {locals:#?}");

    // Filter: indexed on Locals returns empty.
    let indexed = ok(
        dap,
        "variables",
        json!({"variablesReference": locals_ref, "filter": "indexed"}),
    )["variables"]
        .as_array()
        .expect("variables")
        .clone();
    assert!(indexed.is_empty(), "Locals has no indexed children: {indexed:#?}");

    // `evaluate` on the async frame resolves `scaled` and rejects unknown names.
    let eval = ok(dap, "evaluate", json!({"expression": "scaled", "frameId": leaf_frame_id}));
    assert_eq!(eval["result"], scaled["value"], "{eval}");
    assert_eq!(eval["type"], "u32", "{eval}");
    let missing = err(
        dap,
        "evaluate",
        json!({"expression": "does_not_exist", "frameId": leaf_frame_id}),
    );
    assert!(missing.contains("does_not_exist"), "{missing}");

    scaled_val
}

#[test]
fn dap_stack_trace_scopes_variables_and_evaluate_on_parked_task()
{
    run(|_t| {
        let fixture = fixture!("async_tokio");
        let mut dap = DapClient::start();
        let _stopped_os_thread = stop_in_running_task(&mut dap, &fixture, &[]);

        let threads = ok(&mut dap, "threads", Value::Null)["threads"]
            .as_array()
            .expect("threads")
            .clone();
        let parked = threads_matching(&threads, &format!("{FIXTURE}::parked_outer"));
        assert_eq!(parked.len(), 3, "expected 3 parked_outer tasks: {threads:#?}");

        let leaf_line = i64::from(fixture.marker_line("leaf_await"));
        let outer_line = i64::from(fixture.marker_line("outer_await"));
        let mut seen_scaled = BTreeSet::new();
        for task in &parked {
            let task_tid = task["id"].as_i64().expect("task threadId");
            seen_scaled.insert(inspect_parked_task(&mut dap, task_tid, leaf_line, outer_line));
        }

        // The 3 parked tasks had index 0, 1, 2 => scaled = 0, 10, 20.
        assert_eq!(seen_scaled, BTreeSet::from([0, 10, 20]));

        // Stepping a parked async task fails cleanly rather than confusing it with an OS thread.
        let parked_tid = parked[0]["id"].as_i64().expect("task tid");
        let step_err = err(&mut dap, "next", json!({"threadId": parked_tid}));
        assert!(step_err.contains("parked async task"), "{step_err}");

        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });
}

#[test]
fn dap_async_handles_invalidate_on_resume()
{
    run(|_t| {
        let fixture = fixture!("async_tokio");
        let mut dap = DapClient::start();
        let stopped_os_thread = stop_in_running_task(&mut dap, &fixture, &[]);

        let threads = ok(&mut dap, "threads", Value::Null)["threads"]
            .as_array()
            .expect("threads")
            .clone();
        let parked = threads_matching(&threads, &format!("{FIXTURE}::parked_outer"));
        assert!(!parked.is_empty(), "expected parked tasks: {threads:#?}");
        let old_task_tid = parked[0]["id"].as_i64().expect("task tid");

        let trace = ok(&mut dap, "stackTrace", json!({"threadId": old_task_tid}));
        let old_frame_id = trace["stackFrames"][0]["id"].as_i64().expect("frameId");
        let scopes = ok(&mut dap, "scopes", json!({"frameId": old_frame_id}));
        let old_locals_ref = scope(&scopes, "Locals")["variablesReference"].as_i64().expect("locals ref");

        // Step the OS thread so the process resumes and stops at a new stop generation.
        ok(&mut dap, "next", json!({"threadId": stopped_os_thread}));
        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "step", "{stopped}");

        // Every async handle from the earlier stop is now stale.
        let stale_thread = err(&mut dap, "stackTrace", json!({"threadId": old_task_tid}));
        assert!(stale_thread.starts_with("stale_handle"), "{stale_thread}");
        let stale_frame = err(&mut dap, "scopes", json!({"frameId": old_frame_id}));
        assert!(stale_frame.starts_with("stale_handle"), "{stale_frame}");
        let stale_vars = err(&mut dap, "variables", json!({"variablesReference": old_locals_ref}));
        assert!(stale_vars.starts_with("stale_handle"), "{stale_vars}");

        // Fresh `threads` at the new stop assigns new non-reused ids.
        let new_threads = ok(&mut dap, "threads", Value::Null)["threads"]
            .as_array()
            .expect("threads")
            .clone();
        let new_parked = threads_matching(&new_threads, &format!("{FIXTURE}::parked_outer"));
        assert!(!new_parked.is_empty(), "expected parked tasks after step: {new_threads:#?}");
        for task in &new_parked {
            let new_id = task["id"].as_i64().expect("new task tid");
            assert_ne!(new_id, old_task_tid, "stale async task thread id must not be reused");
        }

        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });
}

#[test]
fn dap_next_over_pending_await_follows_the_task_to_another_thread()
{
    run(|_t| {
        let fixture = fixture!("async_stepping");
        let mut dap = DapClient::start();
        ok(&mut dap, "initialize", json!({"adapterID": "ferros"}));
        let source = fixture.source_path().to_str().expect("utf-8 path").to_owned();
        ok(
            &mut dap,
            "setBreakpoints",
            json!({"source": {"path": source}, "breakpoints": [{"line": fixture.marker_line("steal_before")}]}),
        );
        ok(&mut dap, "launch", json!({"program": fixture.path(), "args": ["work_steal"]}));
        ok(&mut dap, "configurationDone", Value::Null);
        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
        let before = stopped["threadId"].as_i64().expect("a thread id");

        // To the `.await` line, then over it: the task parks and wakes on the other worker.
        let mut thread = before;
        for marker in ["steal_await", "steal_after"] {
            ok(&mut dap, "next", json!({"threadId": thread}));
            let stopped = dap.wait_event("stopped")["body"].clone();
            assert_eq!(stopped["reason"], "step", "{stopped}");
            thread = stopped["threadId"].as_i64().expect("a thread id");
            let trace = ok(&mut dap, "stackTrace", json!({"threadId": thread}));
            assert_eq!(
                trace["stackFrames"][0]["line"],
                fixture.marker_line(marker),
                "{marker}: {trace}"
            );
        }
        assert_ne!(thread, before, "expected task to resume on a different OS worker thread");

        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });
}
