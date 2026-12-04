//! `ferros dap` inspection against a real fixture (issue #460): `stackTrace`, `scopes`,
//! `variables` with paging, `evaluate`, and stop-scoped handles that fail once the
//! program has resumed.
#![cfg(target_os = "macos")]

use ferros_tests::dap_client::DapClient;
use ferros_tests::fixture::Fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};
use serde_json::{Value, json};

const FIXTURE: &str = "ferros_fixture_values_paths";

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// The response to `command`, asserting it succeeded.
fn ok(dap: &mut DapClient, command: &str, arguments: Value) -> Value
{
    let response = dap.request(command, arguments);
    assert_eq!(response["success"], true, "{command}: {response}");
    response["body"].clone()
}

/// Start `values_paths` and stop at the `marker` line; returns the stopped thread.
fn stop_at(dap: &mut DapClient, fixture: &Fixture, tag: &str, marker: &str) -> i64
{
    ok(dap, "initialize", json!({"adapterID": "ferros"}));
    let source = fixture.source_path().to_str().expect("utf-8 path").to_owned();
    ok(
        dap,
        "setBreakpoints",
        json!({"source": {"path": source}, "breakpoints": [{"line": fixture.marker_line(marker)}]}),
    );
    ok(dap, "launch", json!({"program": fixture.path(), "args": [tag]}));
    ok(dap, "configurationDone", Value::Null);
    let stopped = dap.wait_event("stopped")["body"].clone();
    assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
    stopped["threadId"].as_i64().expect("a thread id")
}

/// The innermost frame of `thread`'s `stackTrace`.
fn top_frame(dap: &mut DapClient, thread: i64) -> Value
{
    let trace = ok(dap, "stackTrace", json!({"threadId": thread, "startFrame": 0, "levels": 1}));
    let frames = trace["stackFrames"].as_array().expect("stackFrames");
    assert_eq!(frames.len(), 1, "levels: 1 returns one frame: {trace}");
    frames[0].clone()
}

/// The scopes of frame `frame_id`, by name.
fn scope(scopes: &Value, name: &str) -> Value
{
    scopes["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .find(|scope| scope["name"] == name)
        .unwrap_or_else(|| panic!("no {name} scope: {scopes}"))
        .clone()
}

/// The `variables` page of `reference`.
fn variables(dap: &mut DapClient, reference: &Value, page: Option<(u64, u64)>) -> Vec<Value>
{
    let mut arguments = json!({"variablesReference": reference});
    if let Some((start, count)) = page {
        arguments["start"] = json!(start);
        arguments["count"] = json!(count);
    }
    ok(dap, "variables", arguments)["variables"]
        .as_array()
        .expect("variables")
        .clone()
}

fn named<'a>(variables: &'a [Value], name: &str) -> &'a Value
{
    variables
        .iter()
        .find(|variable| variable["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {variables:#?}"))
}

/// `variables` as `name = value` lines joined by `; `.
fn listing(variables: &[Value]) -> String
{
    variables
        .iter()
        .map(|variable| {
            format!(
                "{} = {}",
                variable["name"].as_str().expect("name"),
                variable["value"].as_str().expect("value")
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The names of `values` joined by spaces.
fn names(values: &[Value]) -> String
{
    values
        .iter()
        .map(|value| value["name"].as_str().expect("a name"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `stackTrace` at the `value_tree` breakpoint: the innermost frame and `main`, its caller.
fn check_stack(dap: &mut DapClient, fixture: &Fixture, thread: i64) -> (Value, Value)
{
    let frame = top_frame(dap, thread);
    assert_eq!(frame["name"], format!("{FIXTURE}::value_tree"), "{frame}");
    assert_eq!(frame["line"], fixture.marker_line("value_tree"), "{frame}");
    let path = frame["source"]["path"].as_str().expect("a source path");
    assert!(path.ends_with("/fixtures/values_paths.rs"), "{frame}");
    assert_eq!(frame["source"]["name"], "values_paths.rs", "{frame}");
    assert!(frame["instructionPointerReference"].as_str().unwrap().starts_with("0x"));
    let trace = ok(dap, "stackTrace", json!({"threadId": thread}));
    let frames = trace["stackFrames"].as_array().expect("stackFrames");
    assert_eq!(frames[1]["name"], format!("{FIXTURE}::main"), "the caller is main: {trace}");
    assert_eq!(frames[1]["line"].as_i64().map(|line| line > 0), Some(true), "{trace}");
    assert_eq!(trace["totalFrames"].as_u64(), Some(frames.len() as u64), "{trace}");
    let caller = ok(dap, "stackTrace", json!({"threadId": thread, "startFrame": 1, "levels": 1}));
    let caller = caller["stackFrames"][0].clone();
    assert_eq!(caller["name"], format!("{FIXTURE}::main"), "{caller}");
    (frame, caller)
}

/// The Locals scope: `inventory` expands to its fields, `items` to its elements, and
/// `big` a page at a time.
fn check_locals(dap: &mut DapClient, scopes: &Value)
{
    let locals = variables(dap, &scope(scopes, "Locals")["variablesReference"], None);
    let inventory = named(&locals, "inventory");
    assert_eq!(inventory["type"], format!("{FIXTURE}::Inventory"), "{inventory}");
    assert!(
        inventory["value"]
            .as_str()
            .unwrap()
            .starts_with(&format!(r#"{FIXTURE}::Inventory {{ label: "stock", items: [1, 2, 3]"#)),
        "{inventory}"
    );
    assert_eq!(inventory["namedVariables"], 4, "{inventory}");
    let fields = variables(dap, &inventory["variablesReference"], None);
    assert_eq!(names(&fields), "label items counts big");
    assert_eq!(fields[0]["value"], r#""stock""#);
    assert_eq!(fields[0]["variablesReference"], 0, "a string is a leaf");

    // `items` is a Vec: its elements, all at once.
    let items = &fields[1];
    assert_eq!(items["value"], "[1, 2, 3] (len: 3, capacity: 3)");
    assert_eq!(items["indexedVariables"], 3, "{items}");
    let elements = variables(dap, &items["variablesReference"], None);
    assert_eq!(listing(&elements), "[0] = 1; [1] = 2; [2] = 3");
    assert_eq!(elements[0]["type"], "u32");

    // `big` is a Vec of 1000: one page from the middle, a short last page.
    let big = &fields[3];
    assert_eq!(big["indexedVariables"], 1000, "{big}");
    let page = variables(dap, &big["variablesReference"], Some((500, 3)));
    assert_eq!(listing(&page), "[500] = 500; [501] = 501; [502] = 502");
    let tail = variables(dap, &big["variablesReference"], Some((998, 10)));
    assert_eq!(listing(&tail), "[998] = 998; [999] = 999");
}

/// The Registers scopes of the innermost frame and its caller.
fn check_registers(dap: &mut DapClient, scopes: &Value, frame: &Value, caller: &Value)
{
    // The innermost frame's are the thread's, named as `registers` names them.
    let registers = variables(dap, &scope(scopes, "Registers")["variablesReference"], None);
    let pc = named(&registers, "pc")["value"].as_str().expect("pc");
    assert_eq!(pc, frame["instructionPointerReference"], "the frame's pc is the thread's");
    named(&registers, "x0");
    named(&registers, "cpsr");
    // A caller's are the ones the unwind recovered.
    let caller_scopes = ok(dap, "scopes", json!({"frameId": caller["id"]}));
    let caller_registers = variables(dap, &scope(&caller_scopes, "Registers")["variablesReference"], None);
    assert_eq!(
        named(&caller_registers, "pc")["value"],
        caller["instructionPointerReference"],
        "{caller_registers:#?}"
    );
    named(&caller_registers, "sp");
}

/// `evaluate`: a field path, a path into a collection, an expandable value, and paths
/// looked up in the caller's frame.
fn check_evaluate(dap: &mut DapClient, frame: &Value, caller: &Value)
{
    let label = ok(
        dap,
        "evaluate",
        json!({"expression": "inventory.label", "frameId": frame["id"], "context": "hover"}),
    );
    assert_eq!(label["result"], r#""stock""#, "{label}");
    assert_eq!(label["variablesReference"], 0, "{label}");
    let element = ok(
        dap,
        "evaluate",
        json!({"expression": "inventory.big[7]", "frameId": frame["id"], "context": "watch"}),
    );
    assert_eq!(element["result"], "7", "{element}");
    assert_eq!(element["type"], "u64", "{element}");
    let counts = ok(
        dap,
        "evaluate",
        json!({"expression": "inventory.counts", "frameId": frame["id"], "context": "repl"}),
    );
    assert_eq!(counts["indexedVariables"], 1, "{counts}");
    let entries = variables(dap, &counts["variablesReference"], None);
    assert_eq!(listing(&entries), format!("7 = {FIXTURE}::Inner {{ x: 70, y: 71 }}"));
    let missing = dap.request("evaluate", json!({"expression": "nope", "frameId": frame["id"]}));
    assert_eq!(missing["success"], false, "{missing}");
    assert!(missing["message"].as_str().unwrap().contains("nope"), "{missing}");
    // Evaluated in the caller, `inventory` is not in scope but `count` is.
    let in_main = dap.request("evaluate", json!({"expression": "inventory", "frameId": caller["id"]}));
    assert_eq!(in_main["success"], false, "{in_main}");
    let count = ok(dap, "evaluate", json!({"expression": "count", "frameId": caller["id"]}));
    assert_eq!(count["result"], "6", "main's local, read in main's frame: {count}");
}

/// At the `value_tree` breakpoint: the stack names `value_tree` at its line, the frame has
/// Locals, Statics and Registers, `inventory` expands to its fields and `big` a page at a
/// time, the registers include pc, and `evaluate` of a field path returns its value.
#[test]
fn stack_scopes_variables_and_evaluate_at_a_breakpoint()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let mut dap = DapClient::start();
        let thread = stop_at(&mut dap, &fixture, tag.as_str(), "value_tree");

        let (frame, caller) = check_stack(&mut dap, &fixture, thread);
        let scopes = ok(&mut dap, "scopes", json!({"frameId": frame["id"]}));
        assert_eq!(
            names(scopes["scopes"].as_array().expect("scopes")),
            "Locals Statics Registers"
        );
        assert_eq!(scope(&scopes, "Locals")["presentationHint"], "locals");
        assert_eq!(scope(&scopes, "Statics")["expensive"], true);
        assert_eq!(scope(&scopes, "Registers")["presentationHint"], "registers");

        check_locals(&mut dap, &scopes);
        check_registers(&mut dap, &scopes, &frame, &caller);
        // Statics: the main executable's, by qualified name.
        let statics = variables(&mut dap, &scope(&scopes, "Statics")["variablesReference"], None);
        named(&statics, &format!("{FIXTURE}::BIG"));
        check_evaluate(&mut dap, &frame, &caller);
    });
}

/// After a step, every frame id and variablesReference from the previous stop fails with
/// `stale_handle` instead of answering with the new stop's data.
#[test]
fn handles_from_a_previous_stop_are_stale()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let mut dap = DapClient::start();
        let thread = stop_at(&mut dap, &fixture, tag.as_str(), "value_tree");

        let frame = top_frame(&mut dap, thread);
        let scopes = ok(&mut dap, "scopes", json!({"frameId": frame["id"]}));
        let locals_ref = scope(&scopes, "Locals")["variablesReference"].clone();
        let locals = variables(&mut dap, &locals_ref, None);
        let inventory_ref = named(&locals, "inventory")["variablesReference"].clone();
        assert_ne!(inventory_ref, 0);

        ok(&mut dap, "next", json!({"threadId": thread}));
        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "step", "{stopped}");

        for reference in [&locals_ref, &inventory_ref] {
            let stale = dap.request("variables", json!({"variablesReference": reference}));
            assert_eq!(stale["success"], false, "{stale}");
            assert!(stale["message"].as_str().unwrap().starts_with("stale_handle"), "{stale}");
        }
        let stale = dap.request("scopes", json!({"frameId": frame["id"]}));
        assert_eq!(stale["success"], false, "{stale}");
        assert!(stale["message"].as_str().unwrap().starts_with("stale_handle"), "{stale}");
        let stale = dap.request("evaluate", json!({"expression": "inventory", "frameId": frame["id"]}));
        assert_eq!(stale["success"], false, "{stale}");

        // The new stop hands out new handles that work.
        let frame = top_frame(&mut dap, thread);
        let scopes = ok(&mut dap, "scopes", json!({"frameId": frame["id"]}));
        let locals = variables(&mut dap, &scope(&scopes, "Locals")["variablesReference"], None);
        named(&locals, "inventory");
    });
}
