//! The DAP server against the scripted `MockBackend`: requests in, framed messages out.

use std::io::{self, Cursor, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, ImageRole, LoadedImage, StdioSpec};
use ferros_core::controller::{CaptureEndpoints, CapturedStream, StdioCapture};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::BuildIdentity;
use ferros_core::{Address, ProcessId, Session, StopEvent, ThreadId};
use serde_json::{Value, json};

use super::transport::{read_frame, write_frame};
use super::{Engine, Server};

const THREAD: ThreadId = ThreadId(7);
const CODE: u64 = 0x1_0000;

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(CODE);
    MockBackend::new()
        .with_pid(ProcessId(42))
        .with_thread(THREAD, registers)
        .with_region(Address::new(CODE), "r-x", vec![0u8; 64])
        .with_image(LoadedImage {
            path: "/bin/prog".into(),
            load_address: Address::new(CODE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        })
}

/// Captured output held in memory: the "program" wrote `stdout` before it ran.
struct MemoryCapture
{
    stdout: &'static [u8],
}

impl StdioCapture for MemoryCapture
{
    fn open(&mut self) -> io::Result<CaptureEndpoints>
    {
        Ok(CaptureEndpoints {
            stdout: CapturedStream {
                spec: StdioSpec::Path("/capture/stdout".into()),
                reader: Box::new(Cursor::new(self.stdout)),
                probe: None,
            },
            stderr: CapturedStream {
                spec: StdioSpec::Path("/capture/stderr".into()),
                reader: Box::new(Cursor::new(&b""[..])),
                probe: None,
            },
            launch_guard: Box::new(()),
        })
    }
}

fn engine(mock: &MockBackend, stdout: Option<&'static [u8]>) -> Engine
{
    let mock = mock.clone();
    Box::new(move || {
        let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        let capture = stdout.map(|stdout| Box::new(MemoryCapture { stdout }) as Box<dyn StdioCapture>);
        Ok((session, capture))
    })
}

/// A `Write` whose bytes the test reads back after the server finished.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()>
    {
        Ok(())
    }
}

/// Frames the requests `(command, arguments)`, numbered from 1.
fn requests(requests: Vec<(&str, Value)>) -> Vec<u8>
{
    let mut bytes = Vec::new();
    for (index, (command, arguments)) in requests.into_iter().enumerate() {
        let mut request = json!({"seq": index + 1, "type": "request", "command": command});
        if !arguments.is_null() {
            request["arguments"] = arguments;
        }
        write_frame(&mut bytes, &serde_json::to_vec(&request).unwrap()).unwrap();
    }
    bytes
}

/// Runs a server over `input` and returns every message it wrote.
fn serve(engine: Engine, input: Vec<u8>) -> Vec<Value>
{
    let output = Shared::default();
    Server::new(Box::new(output.clone()), engine)
        .serve(Cursor::new(input))
        .expect("serve");
    frames(&output)
}

/// A reader that hands out `first`, then waits until the server's output contains
/// `marker` before it hands out `then` (requests that depend on an event).
struct Paced
{
    current: Cursor<Vec<u8>>,
    then: Option<Vec<u8>>,
    marker: &'static str,
    output: Shared,
}

impl io::Read for Paced
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>
    {
        loop {
            let read = self.current.read(buf)?;
            if read > 0 {
                return Ok(read);
            }
            let Some(then) = self.then.take() else {
                return Ok(0);
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            while !String::from_utf8_lossy(&self.output.0.lock().unwrap_or_else(PoisonError::into_inner))
                .contains(self.marker)
            {
                assert!(Instant::now() < deadline, "the server never wrote {}", self.marker);
                std::thread::sleep(Duration::from_millis(2));
            }
            self.current = Cursor::new(then);
        }
    }
}

/// Serves `first`, then `then` once the output contains `marker`.
fn serve_paced(engine: Engine, first: Vec<u8>, marker: &'static str, then: Vec<u8>) -> Vec<Value>
{
    let output = Shared::default();
    let reader = Paced {
        current: Cursor::new(first),
        then: Some(then),
        marker,
        output: output.clone(),
    };
    Server::new(Box::new(output.clone()), engine)
        .serve(io::BufReader::new(reader))
        .expect("serve");
    frames(&output)
}

/// Every message written to `output`.
fn frames(output: &Shared) -> Vec<Value>
{
    let bytes = output.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let mut reader = Cursor::new(bytes);
    let mut messages = Vec::new();
    while let Some(payload) = read_frame(&mut reader).expect("a frame") {
        messages.push(serde_json::from_slice(&payload).expect("JSON"));
    }
    messages
}

fn response<'a>(messages: &'a [Value], command: &str) -> &'a Value
{
    messages
        .iter()
        .find(|message| message["type"] == "response" && message["command"] == command)
        .unwrap_or_else(|| panic!("no {command} response in {messages:#?}"))
}

fn events<'a>(messages: &'a [Value], name: &str) -> Vec<&'a Value>
{
    messages
        .iter()
        .filter(|message| message["type"] == "event" && message["event"] == name)
        .collect()
}

fn position(messages: &[Value], predicate: impl Fn(&Value) -> bool) -> usize
{
    messages
        .iter()
        .position(predicate)
        .unwrap_or_else(|| panic!("message not found in {messages:#?}"))
}

#[test]
fn initialize_reports_capabilities_then_initialized()
{
    let messages = serve(
        engine(&mock(), None),
        requests(vec![("initialize", json!({"adapterID": "ferros"}))]),
    );
    let initialize = response(&messages, "initialize");
    assert_eq!(initialize["success"], true);
    assert_eq!(initialize["request_seq"], 1);
    assert_eq!(initialize["body"]["supportsConfigurationDoneRequest"], true);
    assert_eq!(initialize["body"]["supportsTerminateRequest"], true);
    assert_eq!(initialize["body"]["supportsFunctionBreakpoints"], true);
    assert_eq!(initialize["body"]["supportsEvaluateForHovers"], true);
    assert_eq!(initialize["body"]["supportsSingleThreadExecutionRequests"], false);
    assert_eq!(initialize["body"]["exceptionBreakpointFilters"], json!([]));
    assert_eq!(messages[1]["event"], "initialized", "{messages:#?}");
    let seqs: Vec<_> = messages.iter().map(|message| message["seq"].as_i64().unwrap()).collect();
    assert_eq!(seqs, [1, 2]);
}

#[test]
fn unknown_and_malformed_requests_fail_with_a_message()
{
    let messages = serve(
        engine(&mock(), None),
        requests(vec![
            ("frobnicate", Value::Null),
            ("launch", json!({"args": []})),
            ("terminate", Value::Null),
        ]),
    );
    let unknown = response(&messages, "frobnicate");
    assert_eq!(unknown["success"], false);
    assert_eq!(unknown["message"], "unsupported request: frobnicate");
    let launch = response(&messages, "launch");
    assert_eq!(launch["success"], false);
    assert!(launch["message"].as_str().unwrap().contains("program"), "{launch}");
    assert_eq!(response(&messages, "terminate")["success"], false);
}

#[test]
fn launch_runs_at_configuration_done_and_reports_output_then_exit()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    let messages = serve_paced(
        engine(&mock, Some(b"hello from the mock\n")),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "args": ["a"], "env": {"X": "1"}})),
            ("configurationDone", Value::Null),
        ]),
        "\"terminated\"",
        requests(vec![("disconnect", Value::Null)]).into_iter().collect(),
    );
    assert_eq!(response(&messages, "launch")["success"], true);
    assert_eq!(response(&messages, "configurationDone")["success"], true);

    let launch = mock
        .calls()
        .into_iter()
        .find_map(|call| match call {
            MockCall::Launch(spec) => Some(spec),
            _ => None,
        })
        .expect("a launch");
    assert_eq!(launch.args, ["a"]);
    assert_eq!(launch.env.vars, [("X".to_owned(), "1".to_owned())]);
    assert_eq!(launch.stdin, StdioSpec::Null);
    assert_eq!(launch.stdout, StdioSpec::Path("/capture/stdout".into()));

    let output = events(&messages, "output");
    assert_eq!(output.len(), 1, "{messages:#?}");
    assert_eq!(
        output[0]["body"],
        json!({"category": "stdout", "output": "hello from the mock\n"})
    );
    assert_eq!(events(&messages, "continued")[0]["body"]["allThreadsContinued"], true);
    assert_eq!(events(&messages, "exited")[0]["body"], json!({"exitCode": 3}));

    assert_eq!(events(&messages, "continued")[0]["body"]["threadId"], 7);
    // The in-memory capture holds its bytes from the launch on, so only the order against
    // the exit is fixed here; the native test checks a real program's output.
    let output_at = position(&messages, |m| m["event"] == "output");
    let exited = position(&messages, |m| m["event"] == "exited");
    let terminated = position(&messages, |m| m["event"] == "terminated");
    assert!(output_at < exited && exited < terminated, "{messages:#?}");
    assert_eq!(events(&messages, "terminated").len(), 1);
}

#[test]
fn stop_on_entry_reports_the_entry_and_threads()
{
    let mock = mock();
    let messages = serve(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("threads", Value::Null),
            ("disconnect", Value::Null),
        ]),
    );
    let stopped = events(&messages, "stopped");
    assert_eq!(
        stopped[0]["body"],
        json!({"reason": "entry", "threadId": 7, "allThreadsStopped": true})
    );
    assert!(position(&messages, |m| m["command"] == "configurationDone") < position(&messages, |m| m["event"] == "stopped"));
    assert_eq!(
        response(&messages, "threads")["body"],
        json!({"threads": [{"id": 7, "name": "thread 7"}]})
    );
    assert!(events(&messages, "continued").is_empty(), "{messages:#?}");
    // `disconnect` kills the launched program by default; a kill has no exit code.
    assert!(mock.calls().iter().any(|call| matches!(call, MockCall::Kill)));
    assert!(events(&messages, "exited").is_empty(), "{messages:#?}");
    // The kill ends the session: `terminated` is written, before the response.
    assert_eq!(events(&messages, "terminated").len(), 1, "{messages:#?}");
    assert!(
        position(&messages, |m| m["event"] == "terminated") < position(&messages, |m| m["command"] == "disconnect"),
        "{messages:#?}"
    );
}

#[test]
fn disconnect_writes_the_output_and_exit_it_causes_before_its_response()
{
    let mock = mock();
    let messages = serve(
        engine(&mock, Some(b"last words\n")),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("disconnect", json!({"terminateDebuggee": true})),
        ]),
    );
    assert_eq!(response(&messages, "disconnect")["success"], true);
    let output = events(&messages, "output");
    assert_eq!(output.len(), 1, "{messages:#?}");
    assert_eq!(output[0]["body"]["output"], "last words\n");
    let output_at = position(&messages, |m| m["event"] == "output");
    let terminated = position(&messages, |m| m["event"] == "terminated");
    let disconnect = position(&messages, |m| m["command"] == "disconnect");
    assert!(output_at < terminated && terminated < disconnect, "{messages:#?}");
}

#[test]
fn a_failed_configuration_done_can_be_retried()
{
    let mock = mock();
    mock.fail_next(MockCallKind::Resume, BackendError::InvalidState("refused".into()));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let messages = serve_paced(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog"})),
            ("configurationDone", Value::Null),
            ("configurationDone", Value::Null),
        ]),
        "\"terminated\"",
        Vec::new(),
    );
    let done: Vec<_> = messages
        .iter()
        .filter(|m| m["type"] == "response" && m["command"] == "configurationDone")
        .collect();
    assert_eq!(done[0]["success"], false, "{messages:#?}");
    assert_eq!(done[1]["success"], true, "{messages:#?}");
    let resumes = mock.calls().iter().filter(|call| matches!(call, MockCall::Resume(_))).count();
    assert_eq!(resumes, 2, "{messages:#?}");
    assert_eq!(events(&messages, "exited")[0]["body"]["exitCode"], 0);
}

#[test]
fn configuration_done_before_launch_still_starts_the_program()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let messages = serve_paced(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("configurationDone", Value::Null),
            ("launch", json!({"program": "/bin/prog"})),
        ]),
        "\"terminated\"",
        Vec::new(),
    );
    assert_eq!(response(&messages, "launch")["success"], true);
    assert_eq!(events(&messages, "exited")[0]["body"]["exitCode"], 0);
}

#[test]
fn a_breakpoint_stop_is_reported_and_terminate_kills()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    let messages = serve_paced(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog"})),
            ("configurationDone", Value::Null),
        ]),
        "\"stopped\"",
        requests(vec![("terminate", Value::Null), ("threads", Value::Null)]),
    );
    let stopped = events(&messages, "stopped");
    assert_eq!(
        stopped[0]["body"],
        json!({"reason": "exception", "threadId": 7, "allThreadsStopped": true, "text": "signal 11"})
    );
    assert_eq!(response(&messages, "terminate")["success"], true);
    assert!(mock.calls().iter().any(|call| matches!(call, MockCall::Kill)));
    assert_eq!(events(&messages, "terminated").len(), 1, "{messages:#?}");
}

#[test]
fn disconnect_detaches_an_attached_process()
{
    let mock = mock();
    let messages = serve(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("attach", json!({"pid": 42})),
            ("threads", Value::Null),
            ("disconnect", json!({"terminateDebuggee": false})),
        ]),
    );
    assert_eq!(response(&messages, "attach")["success"], true);
    assert_eq!(response(&messages, "threads")["body"]["threads"][0]["id"], 7);
    assert_eq!(response(&messages, "disconnect")["success"], true);
    let calls = mock.calls();
    assert!(calls.iter().any(|call| matches!(call, MockCall::Attach(ProcessId(42)))));
    assert!(calls.iter().any(|call| matches!(call, MockCall::Detach)));
    assert!(!calls.iter().any(|call| matches!(call, MockCall::Kill)));
}

/// Before `launch` breakpoints are kept unverified with their client ids; conditions are
/// refused per breakpoint; an empty exception filter list is accepted and a filter is
/// not; a step or continue without a process fails.
#[test]
fn breakpoints_before_launch_are_pending_and_execution_needs_a_process()
{
    let messages = serve(
        engine(&mock(), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            (
                "setBreakpoints",
                json!({"source": {"path": "/src/main.rs"}, "breakpoints": [{"line": 4}, {"line": 9, "condition": "x > 1"}]}),
            ),
            ("setFunctionBreakpoints", json!({"breakpoints": [{"name": "main"}]})),
            ("setExceptionBreakpoints", json!({"filters": []})),
            ("setExceptionBreakpoints", json!({"filters": ["panic"]})),
            (
                "setBreakpoints",
                json!({"source": {"path": "/src/main.rs"}, "breakpoints": [{"line": 4}]}),
            ),
            ("next", json!({"threadId": 7})),
            ("continue", json!({"threadId": 7})),
        ]),
    );
    let by_seq = |seq: i64| {
        messages
            .iter()
            .find(|message| message["type"] == "response" && message["request_seq"] == seq)
            .unwrap_or_else(|| panic!("no response to {seq}: {messages:#?}"))
    };
    let lines = by_seq(2);
    assert_eq!(lines["success"], true, "{lines}");
    let breakpoints = lines["body"]["breakpoints"].as_array().unwrap();
    assert_eq!(breakpoints.len(), 2);
    assert_eq!(breakpoints[0]["id"], 1);
    assert_eq!(breakpoints[0]["verified"], false);
    assert_eq!(breakpoints[0]["line"], 4);
    assert_eq!(breakpoints[0]["source"]["name"], "main.rs");
    assert_eq!(breakpoints[1]["message"], "conditional breakpoints are not supported");
    let functions = by_seq(3);
    assert_eq!(functions["body"]["breakpoints"][0]["id"], 3, "{functions}");
    assert_eq!(by_seq(4)["success"], true);
    assert_eq!(by_seq(5)["success"], false);
    // Line 4 is asked for again: it keeps its id.
    assert_eq!(
        by_seq(6)["body"]["breakpoints"],
        json!([{"id": 1, "verified": false, "message": "the program has not started", "source": {"name": "main.rs", "path": "/src/main.rs"}, "line": 4}])
    );
    assert_eq!(by_seq(7)["message"], "there is no process");
    assert_eq!(by_seq(8)["message"], "there is no process");
}

/// A breakpoint asked for again with other options is replaced, keeping its id: a
/// condition added reports it unsupported, a condition removed sets it again;
/// duplicates with different options get one result each.
#[test]
fn breakpoint_options_changed_take_effect()
{
    let source = json!({"path": "/src/main.rs"});
    let messages = serve(
        engine(&mock(), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            (
                "setBreakpoints",
                json!({"source": source, "breakpoints": [{"line": 4}, {"line": 9, "condition": "x"}]}),
            ),
            (
                "setBreakpoints",
                json!({"source": source, "breakpoints": [{"line": 4, "condition": "x"}, {"line": 9}]}),
            ),
            (
                "setBreakpoints",
                json!({"source": source, "breakpoints": [{"line": 5}, {"line": 5, "logMessage": "hi"}]}),
            ),
        ]),
    );
    let body = |seq: i64| {
        messages
            .iter()
            .find(|message| message["type"] == "response" && message["request_seq"] == seq)
            .unwrap_or_else(|| panic!("no response to {seq}: {messages:#?}"))["body"]["breakpoints"]
            .clone()
    };
    let changed = body(3);
    assert_eq!(changed[0]["id"], 1, "{changed}");
    assert_eq!(
        changed[0]["message"], "conditional breakpoints are not supported",
        "{changed}"
    );
    assert_eq!(changed[1]["id"], 2, "{changed}");
    assert_eq!(changed[1]["message"], "the program has not started", "{changed}");
    let duplicates = body(4);
    assert_eq!(duplicates[0]["message"], "the program has not started", "{duplicates}");
    assert_eq!(duplicates[1]["message"], "logpoints are not supported", "{duplicates}");
    assert_ne!(duplicates[0]["id"], duplicates[1]["id"], "{duplicates}");
}

/// `linesStartAt1: false` is refused: lines are 1-based throughout.
#[test]
fn zero_based_lines_are_refused()
{
    let messages = serve(
        engine(&mock(), None),
        requests(vec![("initialize", json!({"adapterID": "ferros", "linesStartAt1": false}))]),
    );
    let initialize = response(&messages, "initialize");
    assert_eq!(initialize["success"], false, "{initialize}");
    assert!(
        initialize["message"].as_str().unwrap().contains("linesStartAt1"),
        "{initialize}"
    );
}

/// One setFunctionBreakpoints while the program runs is one controller edit: a single
/// interrupt for both breakpoints, not one each.
#[test]
fn breakpoints_set_while_running_interrupt_once()
{
    let mock = mock();
    let messages = serve_paced(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog"})),
            ("configurationDone", Value::Null),
        ]),
        "\"continued\"",
        requests(vec![
            (
                "setFunctionBreakpoints",
                json!({"breakpoints": [{"name": "a"}, {"name": "b"}]}),
            ),
            ("terminate", Value::Null),
        ]),
    );
    let set = response(&messages, "setFunctionBreakpoints");
    assert_eq!(set["success"], true, "{set}");
    assert_eq!(set["body"]["breakpoints"].as_array().unwrap().len(), 2, "{set}");
    let calls = mock.calls();
    let before_kill = calls
        .iter()
        .position(|call| matches!(call, MockCall::Kill))
        .unwrap_or(calls.len());
    let interrupts = calls[..before_kill]
        .iter()
        .filter(|call| matches!(call, MockCall::Interrupt))
        .count();
    assert_eq!(interrupts, 1, "{calls:#?}");
}

#[test]
fn stack_scopes_and_registers_use_stop_scoped_handles()
{
    // Ids are handed out from 1 in order: the frame is 1, its scopes 2, 3 and 4.
    let messages = serve(
        engine(&mock(), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("stackTrace", json!({"threadId": 7, "levels": 1})),
            ("scopes", json!({"frameId": 1})),
            ("variables", json!({"variablesReference": 4, "count": 2})),
            ("scopes", json!({"frameId": 99})),
            ("variables", json!({"variablesReference": 99})),
            ("evaluate", json!({"expression": "a b"})),
            ("disconnect", Value::Null),
        ]),
    );
    let trace = response(&messages, "stackTrace");
    assert_eq!(trace["success"], true, "{trace}");
    let frame = &trace["body"]["stackFrames"][0];
    assert_eq!(frame["id"], 1, "{frame}");
    assert_eq!(frame["name"], "??", "the mock has no symbols: {frame}");
    assert_eq!(frame["presentationHint"], "subtle", "{frame}");
    assert_eq!(frame["instructionPointerReference"], format!("{CODE:#018x}"), "{frame}");
    assert_eq!(frame["line"], 0, "{frame}");

    let scopes = response(&messages, "scopes");
    assert_eq!(
        scopes["body"]["scopes"],
        json!([
            {"name": "Locals", "presentationHint": "locals", "variablesReference": 2, "expensive": false},
            {"name": "Statics", "variablesReference": 3, "expensive": true},
            {"name": "Registers", "presentationHint": "registers", "variablesReference": 4, "expensive": false},
        ])
    );
    let registers = response(&messages, "variables");
    assert_eq!(
        registers["body"]["variables"][0],
        json!({"name": "pc", "value": format!("{CODE:#018x}"), "variablesReference": 0}),
        "{registers}"
    );
    assert_eq!(
        registers["body"]["variables"].as_array().map(Vec::len),
        Some(2),
        "count pages: {registers}"
    );

    let failed: Vec<&Value> = messages
        .iter()
        .filter(|m| m["type"] == "response" && m["success"] == false)
        .collect();
    assert_eq!(failed.len(), 3, "{failed:#?}");
    assert!(
        failed[0]["message"].as_str().unwrap().starts_with("stale_handle"),
        "{failed:#?}"
    );
    assert!(
        failed[1]["message"].as_str().unwrap().starts_with("stale_handle"),
        "{failed:#?}"
    );
    assert_eq!(failed[2]["command"], "evaluate", "{failed:#?}");
    assert!(
        failed[2]["message"].as_str().unwrap().starts_with("invalid path"),
        "{failed:#?}"
    );
}

/// A stop the controller published while no request was being served is forwarded
/// before the next request: the ids `stackTrace` hands out then belong to that stop and
/// still work for `scopes`, instead of being dropped when the queued `stopped` is
/// forwarded after the request.
#[test]
fn a_request_after_a_queued_stop_gets_ids_of_that_stop()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine(&mock, None));
    let start = vec![
        ("initialize", json!({"adapterID": "ferros"})),
        ("launch", json!({"program": "/bin/prog"})),
        ("configurationDone", Value::Null),
    ];
    for (command, arguments) in start {
        let request = json!({"seq": 1, "type": "request", "command": command, "arguments": arguments});
        server.handle_frame(&serde_json::to_vec(&request).unwrap()).expect("serve");
    }
    // Wait until the controller has published the stop; the server has not read it.
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.debuggee.as_ref().unwrap().controller.status().unwrap().running {
        assert!(Instant::now() < deadline, "the scripted stop never arrived");
        std::thread::sleep(Duration::from_millis(2));
    }
    // Both requests are already waiting when the server looks at its input.
    let (send, receive) = std::sync::mpsc::channel();
    for (seq, (command, arguments)) in vec![
        ("stackTrace", json!({"threadId": 7, "levels": 1})),
        ("scopes", json!({"frameId": 1})),
    ]
    .into_iter()
    .enumerate()
    {
        let request = json!({"seq": seq + 10, "type": "request", "command": command, "arguments": arguments});
        send.send(super::Input::Frame(serde_json::to_vec(&request).unwrap())).unwrap();
    }
    send.send(super::Input::End).unwrap();
    server.serve_inputs(&receive).expect("serve");
    let messages = frames(&output);
    let trace = response(&messages, "stackTrace");
    assert_eq!(trace["body"]["stackFrames"][0]["id"], 1, "{trace}");
    let scopes = response(&messages, "scopes");
    assert_eq!(scopes["success"], true, "the frame id is from the current stop: {scopes}");
    assert!(
        position(&messages, |m| m["event"] == "stopped") < position(&messages, |m| m["command"] == "stackTrace"),
        "the stop is reported before the request it precedes: {messages:#?}"
    );
}

/// `columnsStartAt1: false` is refused like 0-based lines, and `variablesReference: 0`
/// (a leaf's) is an invalid reference, not a stale one.
#[test]
fn zero_based_columns_and_reference_zero_are_refused()
{
    let messages = serve(
        engine(&mock(), None),
        requests(vec![("initialize", json!({"adapterID": "ferros", "columnsStartAt1": false}))]),
    );
    let initialize = response(&messages, "initialize");
    assert_eq!(initialize["success"], false, "{initialize}");
    assert!(
        initialize["message"].as_str().unwrap().contains("columnsStartAt1"),
        "{initialize}"
    );

    let messages = serve(
        engine(&mock(), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("variables", json!({"variablesReference": 0})),
            ("disconnect", Value::Null),
        ]),
    );
    let variables = response(&messages, "variables");
    assert_eq!(variables["success"], false, "{variables}");
    assert!(
        variables["message"].as_str().unwrap().starts_with("invalid reference"),
        "{variables}"
    );
}

/// The program stops after a request sampled the controller's status but before its
/// read: the ids the read hands out belong to the stop the read saw, so `scopes` with
/// the frame id `stackTrace` just answered succeeds instead of failing as stale.
#[test]
fn ids_belong_to_the_stop_their_read_saw()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    // Keep the stop back until the hook releases it.
    mock.hold_scripted_stops(usize::MAX);
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine(&mock, None));
    let start = vec![
        ("initialize", json!({"adapterID": "ferros"})),
        ("launch", json!({"program": "/bin/prog"})),
        ("configurationDone", Value::Null),
    ];
    for (command, arguments) in start {
        let request = json!({"seq": 1, "type": "request", "command": command, "arguments": arguments});
        server.handle_frame(&serde_json::to_vec(&request).unwrap()).expect("serve");
    }
    assert!(server.debuggee.as_ref().unwrap().controller.status().unwrap().running);
    let release = mock.clone();
    server.after_status = Some(Box::new(move |controller| {
        release.hold_scripted_stops(0);
        let deadline = Instant::now() + Duration::from_secs(10);
        while controller.status().unwrap().running {
            assert!(Instant::now() < deadline, "the scripted stop never arrived");
            std::thread::sleep(Duration::from_millis(2));
        }
    }));
    let (send, receive) = std::sync::mpsc::channel();
    for (seq, (command, arguments)) in vec![
        ("stackTrace", json!({"threadId": 7, "levels": 1})),
        ("scopes", json!({"frameId": 1})),
    ]
    .into_iter()
    .enumerate()
    {
        let request = json!({"seq": seq + 10, "type": "request", "command": command, "arguments": arguments});
        send.send(super::Input::Frame(serde_json::to_vec(&request).unwrap())).unwrap();
    }
    send.send(super::Input::End).unwrap();
    server.serve_inputs(&receive).expect("serve");
    let messages = frames(&output);
    let trace = response(&messages, "stackTrace");
    assert_eq!(trace["success"], true, "{trace}");
    assert_eq!(trace["body"]["stackFrames"][0]["id"], 1, "{trace}");
    let scopes = response(&messages, "scopes");
    assert_eq!(
        scopes["success"], true,
        "the frame id is from the stop the read saw: {scopes}"
    );
}
