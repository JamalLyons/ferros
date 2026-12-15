//! `ferros dap` inspection against a real fixture (issue #460): `stackTrace`, `scopes`,
//! `variables` with paging and filters, `evaluate`, stop-scoped handles that fail once the
//! program has resumed, and the controller requests behind them, which name a thread and
//! frame instead of using the selection.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, NodeEvaluation, ResumeMode, Target};
use ferros_core::values::Path;
use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent};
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
    assert_dap_address(&frame["instructionPointerReference"]);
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

/// #669: DAP's one address format: `0x` and 16 lowercase hex digits, zero-padded (JSON
/// contract v1 never pads).
fn assert_dap_address(value: &Value)
{
    let text = value.as_str().unwrap_or_else(|| panic!("not a string: {value}"));
    let digits = text.strip_prefix("0x").unwrap_or_else(|| panic!("not 0x-prefixed: {text}"));
    assert_eq!(digits.len(), 16, "DAP pads addresses to 16 digits: {text}");
    assert!(
        digits.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{text}"
    );
}

/// The Registers scopes of the innermost frame and its caller.
fn check_registers(dap: &mut DapClient, scopes: &Value, frame: &Value, caller: &Value)
{
    // The innermost frame's are the thread's, named as `registers` names them.
    let registers = variables(dap, &scope(scopes, "Registers")["variablesReference"], None);
    let pc = &named(&registers, "pc")["value"];
    assert_dap_address(pc);
    assert_dap_address(&named(&registers, "sp")["value"]);
    assert_eq!(pc, &frame["instructionPointerReference"], "the frame's pc is the thread's");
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

/// The address of a DAP `address` string.
fn dap_address(value: &Value) -> u64
{
    assert_dap_address(value);
    u64::from_str_radix(&value.as_str().expect("a string")[2..], 16).expect("hex")
}

/// #1008: `disassemble` at a stop, from a frame's `instructionPointerReference` and a
/// negative `instructionOffset`, lists the instructions before the pc and the pc's row with
/// its symbol and source line; unreadable memory is padded with `invalid` rows.
#[test]
fn disassemble_lists_instructions_before_the_pc()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let mut dap = DapClient::start();
        let thread = stop_at(&mut dap, &fixture, tag.as_str(), "value_tree");
        let frame = top_frame(&mut dap, thread);
        let pc = dap_address(&frame["instructionPointerReference"]);

        let body = ok(
            &mut dap,
            "disassemble",
            json!({
                "memoryReference": frame["instructionPointerReference"],
                "instructionOffset": -8,
                "instructionCount": 16,
                "resolveSymbols": true,
            }),
        );
        let rows = body["instructions"].as_array().expect("instructions");
        assert_eq!(rows.len(), 16, "{body}");
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(dap_address(&row["address"]), pc - 32 + 4 * index as u64, "{body}");
        }
        let at_pc = &rows[8];
        assert!(at_pc.get("presentationHint").is_none(), "{at_pc}");
        assert_eq!(at_pc["instructionBytes"].as_str().map(str::len), Some(11), "{at_pc}");
        assert_ne!(at_pc["instruction"], "??", "{at_pc}");
        let symbol = at_pc["symbol"].as_str().expect("a symbol");
        assert!(symbol.contains("value_tree"), "{at_pc}");
        let path = at_pc["location"]["path"].as_str().expect("a source path");
        assert!(path.ends_with("/fixtures/values_paths.rs"), "{at_pc}");
        assert_eq!(at_pc["line"], frame["line"], "{at_pc}");
        // The rows before the pc decode too: they are in the same function's code.
        assert!(rows[..8].iter().all(|row| row.get("presentationHint").is_none()), "{body}");

        // Nothing is mapped at address 0, and two rows fall below it: every row is a
        // placeholder, and the count is still met.
        let body = ok(
            &mut dap,
            "disassemble",
            json!({"memoryReference": "0x0", "instructionOffset": -2, "instructionCount": 4}),
        );
        let rows = body["instructions"].as_array().expect("instructions");
        assert_eq!(rows.len(), 4, "{body}");
        assert!(
            rows.iter()
                .all(|row| row["presentationHint"] == "invalid" && row["instruction"] == "??"),
            "{body}"
        );
        assert_eq!(rows[2]["address"], "0x0000000000000000", "{body}");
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

/// Paging and filters: an omitted `count` returns every child even past the engine's page
/// size, `filter` keeps only indexed or only named children, the Statics scope reports its
/// count and pages, and `evaluate` falls back to a static, works without a `frameId`, and
/// reports a path that cannot be evaluated.
#[test]
fn paging_filters_statics_and_evaluate_fallbacks()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let mut dap = DapClient::start();
        let thread = stop_at(&mut dap, &fixture, tag.as_str(), "value_tree");
        let frame = top_frame(&mut dap, thread);
        let scopes = ok(&mut dap, "scopes", json!({"frameId": frame["id"]}));
        let locals = variables(&mut dap, &scope(&scopes, "Locals")["variablesReference"], None);

        // 70 000 entries, more than one engine page (4096): all of them with count omitted.
        let big_hash = named(&locals, "big_hash");
        assert_eq!(big_hash["indexedVariables"], 70_000, "{big_hash}");
        let entries = variables(&mut dap, &big_hash["variablesReference"], None);
        assert_eq!(entries.len(), 70_000, "count omitted returns every child");
        let zero = ok(
            &mut dap,
            "variables",
            json!({"variablesReference": big_hash["variablesReference"], "start": 69_998, "count": 0}),
        );
        assert_eq!(
            zero["variables"].as_array().map(Vec::len),
            Some(2),
            "count 0 is the rest: {zero}"
        );

        // Filters: `inventory` has named children only, `items` indexed ones only.
        let inventory = named(&locals, "inventory");
        let filtered = |dap: &mut DapClient, reference: &Value, filter: &str| {
            ok(dap, "variables", json!({"variablesReference": reference, "filter": filter}))["variables"]
                .as_array()
                .expect("variables")
                .clone()
        };
        let fields = filtered(&mut dap, &inventory["variablesReference"], "named");
        assert_eq!(names(&fields), "label items counts big");
        assert_eq!(
            filtered(&mut dap, &inventory["variablesReference"], "indexed"),
            Vec::<Value>::new()
        );
        let items = named(&fields, "items");
        assert_eq!(filtered(&mut dap, &items["variablesReference"], "indexed").len(), 3);
        assert_eq!(filtered(&mut dap, &items["variablesReference"], "named"), Vec::<Value>::new());

        // Statics: the count is on the scope, and a page holds just that slice.
        let statics_scope = scope(&scopes, "Statics");
        let total = statics_scope["namedVariables"].as_u64().expect("a statics count");
        assert!(total >= 1, "{statics_scope}");
        let all = variables(&mut dap, &statics_scope["variablesReference"], None);
        assert_eq!(all.len() as u64, total);
        let page = variables(&mut dap, &statics_scope["variablesReference"], Some((0, 1)));
        assert_eq!(page.len(), 1);
        assert_eq!(page[0]["name"], all[0]["name"]);
        named(&all, &format!("{FIXTURE}::BIG"));

        // `BIG` is no local: evaluate falls back to the static.
        let big = ok(&mut dap, "evaluate", json!({"expression": "BIG[3]", "frameId": frame["id"]}));
        assert_eq!(big["result"], "42", "{big}");
        // Without a frameId, the selected frame (the stopped one) is used.
        let label = ok(&mut dap, "evaluate", json!({"expression": "inventory.label"}));
        assert_eq!(label["result"], r#""stock""#, "{label}");
        // The root exists but the path does not: NodeEvaluation::Invalid.
        let invalid = dap.request("evaluate", json!({"expression": "inventory.nope", "frameId": frame["id"]}));
        assert_eq!(invalid["success"], false, "{invalid}");
        assert!(
            invalid["message"]
                .as_str()
                .unwrap()
                .starts_with("cannot evaluate 'inventory.nope'"),
            "{invalid}"
        );
    });
}

/// The controller requests DAP uses (`StackTrace`, `ThreadRegisters`, `FrameRegisters`,
/// `FrameNodes`, `EvaluateNode`) answer for the thread they name, a worker stopped in
/// `worker_body`, while `main` is selected with a caller frame, and leave that selection
/// unchanged.
#[test]
fn controller_inspects_a_worker_while_main_is_selected()
{
    const STOP_TIMEOUT: Duration = Duration::from_secs(10);

    harness::run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let body = fixture.marker_line("worker_body");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        // Each worker sleeps 300 ms after the marker, so both stay in `worker_body`.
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
        controller.resume(ResumeMode::Continue).expect("continue");
        let worker = loop {
            match controller.next_event(Some(STOP_TIMEOUT)).expect("controller alive") {
                Some(ControllerEvent::Stopped(StopEvent::Breakpoint { thread, .. })) => break thread,
                Some(ControllerEvent::Continued { .. }) => {}
                other => panic!("expected the breakpoint stop, got {other:?}"),
            }
        };
        assert_ne!(worker, main);
        controller.delete_breakpoint(breakpoint.id).expect("delete");
        controller.select_thread(main).expect("select main");
        controller.select_frame(1).expect("select main's caller frame");
        let selection = |controller: &Controller| {
            let status = controller.status().expect("status");
            (status.selected_thread, status.selected_frame)
        };
        assert_eq!(selection(&controller), (Some(main), 1));

        let trace = controller.stack_trace_for(worker, 64).expect("worker trace");
        let top = &trace.frames()[0];
        assert!(trace.frames().iter().all(|frame| frame.thread == worker));
        assert!(
            top.symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::worker_body")),
            "{top:?}"
        );

        let worker_registers = controller.thread_registers(worker).expect("worker registers");
        let main_registers = controller.thread_registers(main).expect("main registers");
        assert_eq!(worker_registers.pc, top.pc, "the worker's own registers");
        assert_ne!(worker_registers.pc, main_registers.pc);

        let frame_registers = controller
            .frame_registers(worker, 0)
            .expect("worker frame registers")
            .expect("frame 0 exists");
        assert_eq!(frame_registers.dwarf_register(32), Some(top.pc.value()));

        let nodes = controller.frame_nodes(worker, 0).expect("worker locals");
        let id = nodes.iter().find(|node| node.name == "id").expect("`id` in worker_body");
        assert!(id.summary == "1" || id.summary == "2", "{id:?}");

        let path = Path::parse("id").expect("path");
        match controller
            .evaluate_node(worker, 0, path.clone())
            .expect("evaluate in the worker")
        {
            NodeEvaluation::Value(node) => assert_eq!(node.summary, id.summary),
            other => panic!("`id` evaluates in worker_body: {other:?}"),
        }
        // `main` has no `id`: evaluated on the selected frame, the same path is not found.
        assert!(
            !matches!(controller.evaluate_node(main, 1, path), Ok(NodeEvaluation::Value(_))),
            "`id` is not a local of main's frame"
        );

        assert_eq!(selection(&controller), (Some(main), 1), "the selection is unchanged");
    });
}

/// Frames past the first 256 are reachable by paging (issue #530): stopped at the bottom
/// of a 400-deep `recursion`, the page at `startFrame: 256` returns `descend` frames, and
/// paging on reaches `main` with `totalFrames` set.
#[test]
fn stack_trace_pages_reach_frames_past_256()
{
    const DEPTH: usize = 400;
    run(|t| {
        // The tag lets the harness kill the fixture on its deadline; `recursion` reads
        // only its first argument.
        let tag = t.tag();
        let fixture = fixture!("recursion");
        let mut dap = DapClient::start();
        ok(&mut dap, "initialize", json!({"adapterID": "ferros"}));
        let source = fixture.source_path().to_str().expect("utf-8 path").to_owned();
        ok(
            &mut dap,
            "setBreakpoints",
            json!({"source": {"path": source}, "breakpoints": [{"line": fixture.marker_line("bottom")}]}),
        );
        ok(
            &mut dap,
            "launch",
            json!({"program": fixture.path(), "args": [DEPTH.to_string(), tag.as_str()]}),
        );
        ok(&mut dap, "configurationDone", Value::Null);
        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
        let thread = stopped["threadId"].as_i64().expect("a thread id");

        let first = ok(
            &mut dap,
            "stackTrace",
            json!({"threadId": thread, "startFrame": 0, "levels": 256}),
        );
        assert_eq!(first["stackFrames"].as_array().expect("frames").len(), 256, "{first}");
        assert!(first.get("totalFrames").is_none(), "a full first page is not the end");

        let mut start = 256;
        let mut names = Vec::new();
        let total = loop {
            let page = ok(
                &mut dap,
                "stackTrace",
                json!({"threadId": thread, "startFrame": start, "levels": 64}),
            );
            let frames = page["stackFrames"].as_array().expect("frames").clone();
            assert!(!frames.is_empty(), "page at {start} is empty: {page}");
            names.extend(frames.iter().map(|frame| frame["name"].as_str().unwrap_or("").to_owned()));
            start += frames.len();
            if frames.len() < 64 {
                break page["totalFrames"].as_u64().expect("the last page reports totalFrames");
            }
        };
        assert_eq!(total, start as u64);
        assert!(start > DEPTH, "{start} frames for a {DEPTH}-deep recursion");
        assert!(names[0].ends_with("::descend"), "frame 256: {:?}", names[0]);
        assert!(
            names.iter().any(|name| name.ends_with("::main")),
            "paging reached main: {names:?}"
        );
        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });
}

/// `scopes` on a running or exited debuggee fails rather than returning scope handles
/// (issue #615).
#[test]
fn scopes_on_running_or_exited_debuggee_returns_an_error()
{
    run(|t| {
        // Running: stop on entry to obtain a frameId, resume into an infinite loop, then
        // ask for `scopes` while the program runs.
        let tag = t.tag();
        let spinning = fixture!("hot_loop");
        let mut dap = DapClient::start();
        ok(&mut dap, "initialize", json!({"adapterID": "ferros"}));
        ok(
            &mut dap,
            "launch",
            json!({
                "program": spinning.path(),
                "args": ["one-line", tag.as_str()],
                "stopOnEntry": true,
            }),
        );
        ok(&mut dap, "configurationDone", Value::Null);
        let stopped = dap.wait_event("stopped")["body"].clone();
        let thread = stopped["threadId"].as_i64().expect("a thread id");
        let frame = top_frame(&mut dap, thread);
        ok(&mut dap, "continue", json!({"threadId": thread}));
        let running = dap.request("scopes", json!({"frameId": frame["id"]}));
        assert_eq!(running["success"], false, "scopes while running must fail: {running}");
        assert!(running.get("body").is_none(), "no handles while running: {running}");
        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });

    run(|t| {
        // Exited: stop at a breakpoint to obtain a frameId, let the program run to exit,
        // then ask for `scopes`.
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let mut dap = DapClient::start();
        let thread = stop_at(&mut dap, &fixture, tag.as_str(), "value_tree");
        let frame = top_frame(&mut dap, thread);
        ok(&mut dap, "continue", json!({"threadId": thread}));
        let _ = dap.wait_event("exited");
        let exited = dap.request("scopes", json!({"frameId": frame["id"]}));
        assert_eq!(exited["success"], false, "scopes after exit must fail: {exited}");
        assert!(exited.get("body").is_none(), "no handles after exit: {exited}");
        ok(&mut dap, "disconnect", json!({"terminateDebuggee": true}));
    });
}
