//! The DAP server against the scripted `MockBackend`: requests in, framed messages out.

use std::io::{self, Cursor, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ferros_controller::{CaptureEndpoints, CapturedStream, StdioCapture};
use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, ImageRole, LoadedImage, StdioSpec};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::BuildIdentity;
use ferros_core::{Address, ProcessId, Session, StopEvent, ThreadId};
use serde_json::{Value, json};

use super::transport::{read_frame, write_frame};
use super::{Engine, Server};

const THREAD: ThreadId = ThreadId::new(7);
const CODE: u64 = 0x1_0000;

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(CODE);
    MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(THREAD, registers)
        .with_region(Address::new(CODE), "r-x", vec![0u8; 64])
        .with_image(LoadedImage {
            path: "/bin/prog".into(),
            load_address: Address::new(CODE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        })
}

/// A mock backend whose main executable is a valid mock object without DWARF, so
/// symbol lookups report `NoDebugInfo` rather than an image-mapping error.
fn mock_without_debug_info() -> (MockBackend, RemoveFile)
{
    use ferros_core::objfile::mock::{MockObjectFile, MockObjectImage};

    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "ferros-dap-nodwarf-{}-{}.mock",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    std::fs::write(&path, MockObjectFile::new(CODE, 64).to_bytes()).expect("write mock image");
    let mut header = MockObjectImage::new(0..1, 0, 0).with_mapping(CODE, 64).header_bytes();
    header.resize(64, 0);
    let mut registers = arm64_registers();
    registers.pc = Address::new(CODE);
    let mock = MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(THREAD, registers)
        .with_region(Address::new(CODE), "r-x", header)
        .with_image(LoadedImage {
            path: path.clone(),
            load_address: Address::new(CODE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        });
    (mock, RemoveFile(path))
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
            stdin: None,
            launch_guard: Box::new(()),
            handoff: None,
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
    assert_eq!(initialize["body"]["supportsConditionalBreakpoints"], true);
    assert_eq!(initialize["body"]["supportsHitConditionalBreakpoints"], true);
    assert_eq!(initialize["body"]["supportsLogPoints"], true);
    assert_eq!(initialize["body"]["supportsEvaluateForHovers"], true);
    assert_eq!(initialize["body"]["supportSuspendDebuggee"], true);
    assert_eq!(initialize["body"]["supportsSingleThreadExecutionRequests"], false);
    assert_eq!(
        initialize["body"]["exceptionBreakpointFilters"],
        json!([{"filter": "rust-panic", "label": "Rust panic"}])
    );
    assert_eq!(initialize["body"]["supportsExceptionInfoRequest"], true);
    assert_eq!(initialize["body"]["supportsDisassembleRequest"], true);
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
fn disassemble_pads_unreadable_rows_on_both_sides_of_the_mapping()
{
    let mock = mock();
    // The mapping is CODE..CODE + 64: sixteen instructions. Starting four instructions
    // before CODE + 8 puts two rows below it, and twenty rows end two past it.
    let messages = serve(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            (
                "disassemble",
                json!({"memoryReference": format!("{:#018x}", CODE + 8), "instructionOffset": -4, "instructionCount": 20}),
            ),
            ("disassemble", json!({"memoryReference": "nowhere", "instructionCount": 1})),
            ("disconnect", Value::Null),
        ]),
    );
    let body = &response(&messages, "disassemble")["body"];
    let rows = body["instructions"].as_array().expect("instructions");
    assert_eq!(rows.len(), 20, "{body}");
    let addresses: Vec<u64> = rows
        .iter()
        .map(|row| u64::from_str_radix(row["address"].as_str().unwrap().trim_start_matches("0x"), 16).unwrap())
        .collect();
    let expected: Vec<u64> = (0..20).map(|row| CODE - 8 + row * 4).collect();
    assert_eq!(addresses, expected);
    for (index, row) in rows.iter().enumerate() {
        let readable = (2..18).contains(&index);
        if readable {
            assert_eq!(row["instructionBytes"], "00 00 00 00", "{row}");
            assert!(row.get("presentationHint").is_none(), "{row}");
        } else {
            assert_eq!(row["presentationHint"], "invalid", "{row}");
            assert_eq!(row["instruction"], "??", "{row}");
        }
    }
    let failed = messages
        .iter()
        .filter(|message| message["command"] == "disassemble")
        .nth(1)
        .expect("a second disassemble response");
    assert_eq!(failed["success"], false, "{failed}");
    assert!(
        failed["message"].as_str().unwrap().contains("invalid memoryReference"),
        "{failed}"
    );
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
        json!({"reason": "exception", "threadId": 7, "allThreadsStopped": true, "text": "signal 11 (SIGSEGV)"})
    );
    assert_eq!(response(&messages, "terminate")["success"], true);
    assert!(mock.calls().iter().any(|call| matches!(call, MockCall::Kill)));
    assert_eq!(events(&messages, "terminated").len(), 1, "{messages:#?}");
}

/// The `rust-panic` filter set before `launch` is accepted; a panic stop is an
/// `exception` with the message, and `exceptionInfo` describes it. `exceptionInfo` for
/// another thread fails.
#[test]
fn a_panic_stop_is_an_exception_and_exception_info_describes_it()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Panic {
        thread: THREAD,
        pc: Address::new(CODE),
        message: Some("boom 7".to_owned()),
    }));
    let messages = serve_paced(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("setExceptionBreakpoints", json!({"filters": ["rust-panic"]})),
            ("launch", json!({"program": "/bin/prog"})),
            ("configurationDone", Value::Null),
        ]),
        "\"stopped\"",
        requests(vec![
            ("exceptionInfo", json!({"threadId": 7})),
            ("exceptionInfo", json!({"threadId": 8})),
            ("terminate", Value::Null),
        ]),
    );
    assert_eq!(response(&messages, "setExceptionBreakpoints")["success"], true);
    let stopped = events(&messages, "stopped");
    assert_eq!(stopped[0]["body"]["reason"], "exception", "{messages:#?}");
    assert_eq!(stopped[0]["body"]["text"], "panic: boom 7", "{messages:#?}");
    let infos: Vec<_> = messages
        .iter()
        .filter(|message| message["command"] == "exceptionInfo")
        .collect();
    assert_eq!(
        infos[0]["body"],
        json!({"exceptionId": "rust-panic", "description": "panic: boom 7", "breakMode": "always"})
    );
    assert_eq!(infos[1]["success"], false, "{messages:#?}");
    assert_eq!(infos[1]["message"], "thread 8 is not stopped at an exception");
}

/// No request of an editor turns these stops on, but one is an exception like any other.
#[test]
fn a_stop_at_an_error_is_an_exception_too()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::ErrorPropagated {
        thread: THREAD,
        pc: Address::new(CODE),
        error: Some("Low(5)".to_owned()),
    }));
    let messages = serve_paced(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog"})),
            ("configurationDone", Value::Null),
        ]),
        "\"stopped\"",
        requests(vec![("exceptionInfo", json!({"threadId": 7})), ("terminate", Value::Null)]),
    );
    let stopped = events(&messages, "stopped");
    assert_eq!(stopped[0]["body"]["reason"], "exception", "{messages:#?}");
    assert_eq!(
        response(&messages, "exceptionInfo")["body"],
        json!({
            "exceptionId": "error_propagated",
            "description": "error passed up with ?: Low(5)",
            "breakMode": "always",
        })
    );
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
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, MockCall::Attach(pid) if *pid == ProcessId::new(42)))
    );
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, MockCall::Detach(ferros_core::DetachMode::Resume)))
    );
    assert!(!calls.iter().any(|call| matches!(call, MockCall::Kill)));
}

/// `suspendDebuggee` detaches an attached process leaving it stopped (#531).
#[test]
fn disconnect_with_suspend_debuggee_leaves_an_attached_process_stopped()
{
    let mock = mock();
    let messages = serve(
        engine(&mock, None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("attach", json!({"pid": 42})),
            ("disconnect", json!({"suspendDebuggee": true})),
        ]),
    );
    assert_eq!(response(&messages, "disconnect")["success"], true, "{messages:#?}");
    let detaches: Vec<_> = mock
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Detach(mode) => Some(mode),
            _ => None,
        })
        .collect();
    assert_eq!(detaches, [ferros_core::DetachMode::LeaveSuspended]);
    assert_eq!(events(&messages, "terminated").len(), 1, "{messages:#?}");
}

/// `suspendDebuggee` detaches a launched program that is not terminated, leaving it
/// stopped; the launch put it in a session of its own so it outlives the adapter (#535).
/// With `terminateDebuggee` the program is killed and `suspendDebuggee` does not apply.
#[test]
fn disconnect_with_suspend_debuggee_leaves_a_launched_process_stopped()
{
    for (terminate, detach) in [(false, Some(ferros_core::DetachMode::LeaveSuspended)), (true, None)] {
        let mock = mock();
        let messages = serve(
            engine(&mock, None),
            requests(vec![
                ("initialize", json!({"adapterID": "ferros"})),
                ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
                ("disconnect", json!({"terminateDebuggee": terminate, "suspendDebuggee": true})),
            ]),
        );
        assert_eq!(response(&messages, "disconnect")["success"], true, "{messages:#?}");
        let calls = mock.calls();
        let detaches: Vec<_> = calls
            .iter()
            .filter_map(|call| match call {
                MockCall::Detach(mode) => Some(*mode),
                _ => None,
            })
            .collect();
        assert_eq!(detaches, detach.into_iter().collect::<Vec<_>>(), "{calls:?}");
        assert_eq!(
            calls.iter().any(|call| matches!(call, MockCall::Kill)),
            terminate,
            "{calls:?}"
        );
        let group = calls.iter().find_map(|call| match call {
            MockCall::Launch(spec) => Some(spec.process_group),
            _ => None,
        });
        assert_eq!(group, Some(Some(ferros_core::backend::ProcessGroup::NewSession)), "{calls:?}");
    }
}

/// Before `launch` valid breakpoints are kept unverified with their client ids;
/// unparsable conditions are refused per breakpoint with the parser's message; an empty
/// exception filter list and `rust-panic` are accepted, an unknown filter is not; a step
/// or continue without a process fails.
#[test]
fn breakpoints_before_launch_are_pending_and_execution_needs_a_process()
{
    let messages = serve(
        engine(&mock(), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            (
                "setBreakpoints",
                json!({"source": {"path": "/src/main.rs"}, "breakpoints": [{"line": 4}, {"line": 9, "condition": "x >"}]}),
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
    assert_eq!(breakpoints[1]["verified"], false);
    assert_eq!(
        breakpoints[1]["message"],
        ferros_core::values::ValueCondition::parse("x >").unwrap_err(),
    );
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

/// A breakpoint asked for again with other options is replaced, keeping its id: an
/// invalid condition reports the parser's message, removing it marks it pending again;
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
                json!({"source": source, "breakpoints": [{"line": 5}, {"line": 5, "logMessage": "hi {x}"}]}),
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
    let expected_err = ferros_core::values::ValueCondition::parse("x").unwrap_err();
    let changed = body(3);
    assert_eq!(changed[0]["id"], 1, "{changed}");
    assert_eq!(changed[0]["message"], expected_err, "{changed}");
    assert_eq!(changed[1]["id"], 2, "{changed}");
    assert_eq!(changed[1]["message"], "the program has not started", "{changed}");
    let duplicates = body(4);
    assert_eq!(duplicates[0]["message"], "the program has not started", "{duplicates}");
    assert_eq!(duplicates[1]["message"], "the program has not started", "{duplicates}");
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
    let (mock, _file) = mock_without_debug_info();
    // Ids are handed out from 1 in order: the frame is 1, its scopes 2, 3 and 4.
    let messages = serve(
        engine(&mock, None),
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
    let (mock, _file) = mock_without_debug_info();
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
    let (mock, _file) = mock_without_debug_info();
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
    let release = mock;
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

/// Poll `output` until `ready` or `timeout`. A blocked server never makes `ready` true.
fn ready_within(output: &Shared, timeout: Duration, ready: impl Fn(&[Value]) -> bool) -> bool
{
    let deadline = Instant::now() + timeout;
    loop {
        if ready(&frames(output)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `setBreakpoints` / `setFunctionBreakpoints` during `next` are refused at once, so
/// `pause` and `disconnect` still run. The controller would otherwise hold the edit
/// until the step stops, and this server thread would wait for that reply.
#[test]
fn a_breakpoint_edit_during_a_step_is_refused_so_pause_still_runs()
{
    let mock = mock();
    let output = Shared::default();
    let (adapter, mut client) = std::io::pipe().expect("pipe");
    client
        .write_all(&requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("next", json!({"threadId": 7})),
            (
                "setBreakpoints",
                json!({"source": {"path": "/src/main.rs"}, "breakpoints": [{"line": 4}]}),
            ),
            ("setFunctionBreakpoints", json!({"breakpoints": [{"name": "blocked"}]})),
            ("pause", json!({"threadId": 7})),
            ("disconnect", Value::Null),
        ]))
        .expect("write requests");
    drop(client);

    let answered = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&answered);
    let recorded = output.clone();
    let unblock = mock.clone();
    let watch = std::thread::spawn(move || {
        let stepped = ready_within(&recorded, Duration::from_secs(5), |messages| {
            messages
                .iter()
                .any(|message| message["command"] == "next" && message["type"] == "response")
        });
        if !stepped {
            unblock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
            return;
        }
        let edit = ready_within(&recorded, Duration::from_secs(2), |messages| {
            messages
                .iter()
                .any(|message| message["command"] == "setBreakpoints" && message["type"] == "response")
        });
        flag.store(edit, Ordering::SeqCst);
        if !edit {
            // The edit is held until the step stops. Deliver one so the server can exit.
            unblock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
        }
    });

    Server::new(Box::new(output.clone()), engine(&mock, None))
        .serve(std::io::BufReader::new(adapter))
        .expect("serve");
    watch.join().expect("watcher");

    assert!(
        answered.load(Ordering::SeqCst),
        "setBreakpoints was not answered while the step was still outstanding: {:#?}",
        frames(&output)
    );
    let messages = frames(&output);
    let set = response(&messages, "setBreakpoints");
    assert_eq!(set["success"], false, "{set}");
    assert_eq!(
        set["message"], "cannot 'setBreakpoints' while a step runs; wait for its stop or send 'pause' first",
        "{set}"
    );
    let functions = response(&messages, "setFunctionBreakpoints");
    assert_eq!(functions["success"], false, "{functions}");
    assert_eq!(
        functions["message"], "cannot 'setFunctionBreakpoints' while a step runs; wait for its stop or send 'pause' first",
        "{functions}"
    );
    assert_eq!(response(&messages, "pause")["success"], true, "{messages:#?}");
    assert_eq!(response(&messages, "disconnect")["success"], true, "{messages:#?}");
    assert_eq!(response(&messages, "next")["success"], true, "{messages:#?}");
}

/// A synthetic main executable whose line table maps `lines` of `/src/main.rs` to
/// `addresses` (one site each). The mapped bytes and the on-disk file agree, at `base`
/// with no slide.
fn line_table_executable(base: u64, lines: &[(u64, u64)]) -> (std::path::PathBuf, Vec<u8>)
{
    use ferros_core::objfile::DwarfSection;
    use ferros_core::objfile::mock::{MockObjectFile, MockObjectImage};
    use gimli::write::{Address as WriteAddress, AttributeValue, DwarfUnit, EndianVec, LineProgram, LineString, Sections};
    use gimli::{Encoding, Format, LineEncoding, RunTimeEndian};

    let encoding = Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    };
    let mut program = LineProgram::new(
        encoding,
        LineEncoding::default(),
        LineString::String(b"/src".to_vec()),
        None,
        LineString::String(b"main.rs".to_vec()),
        None,
    );
    let directory = program.default_directory();
    let file_id = program.add_file(LineString::String(b"main.rs".to_vec()), directory, None);
    for &(line, address) in lines {
        program.begin_sequence(Some(WriteAddress::Constant(address)));
        let row = program.row();
        row.file = file_id;
        row.line = line;
        row.is_statement = true;
        program.generate_row();
        program.end_sequence(4);
    }
    let mut unit = DwarfUnit::new(encoding);
    unit.unit.line_program = program;
    let root = unit.unit.root();
    let entry = unit.unit.get_mut(root);
    entry.set(gimli::DW_AT_name, AttributeValue::String(b"main.rs".to_vec()));
    entry.set(gimli::DW_AT_comp_dir, AttributeValue::String(b"/src".to_vec()));
    for (index, &(_, address)) in lines.iter().enumerate() {
        let function = unit.unit.add(root, gimli::DW_TAG_subprogram);
        let entry = unit.unit.get_mut(function);
        entry.set(
            gimli::DW_AT_name,
            AttributeValue::String(format!("line_fn{index}").into_bytes()),
        );
        entry.set(gimli::DW_AT_low_pc, AttributeValue::Address(WriteAddress::Constant(address)));
        entry.set(gimli::DW_AT_high_pc, AttributeValue::Udata(4));
    }
    let mut sections = Sections::new(EndianVec::new(RunTimeEndian::Little));
    unit.write(&mut sections).expect("write synthetic DWARF");
    let mut file_bytes = MockObjectFile::new(base, 0x2000);
    sections
        .for_each(|id, data| {
            if let Some(section) = DwarfSection::from_name(id.name())
                && !data.slice().is_empty()
            {
                file_bytes = std::mem::replace(&mut file_bytes, MockObjectFile::new(0, 0)).with_dwarf(section, data.slice());
            }
            Ok::<(), gimli::write::Error>(())
        })
        .expect("collect sections");
    let path = std::env::temp_dir().join(format!(
        "ferros-dap-lines-{}-{}.mock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::write(&path, file_bytes.to_bytes()).expect("write synthetic image");
    let mut bytes = MockObjectImage::new(0..1, 0, 0).with_mapping(base, 0x2000).header_bytes();
    bytes.resize(0x2000, 0x1F);
    (path, bytes)
}

struct RemoveFile(std::path::PathBuf);

impl Drop for RemoveFile
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The client dropped line 4 (id 1), but its trap stays: `after` (the messages of the
/// edit) tells it so, and tells it the id, so a later stop's `hitBreakpointIds` names a
/// breakpoint it knows.
fn assert_failed_removal_announced(after: &[Value])
{
    let console: Vec<&str> = events(after, "output")
        .iter()
        .filter_map(|event| event["body"]["output"].as_str())
        .collect();
    assert!(
        console
            .iter()
            .any(|line| line.contains("cannot remove breakpoint 1") && line.contains("restore failed")),
        "the failed removal is written to the Debug Console: {after:#?}"
    );
    let announced = events(after, "breakpoint");
    assert_eq!(announced.len(), 1, "{after:#?}");
    assert_eq!(
        announced[0]["body"],
        json!({
            "reason": "new",
            "breakpoint": {
                "id": 1,
                "verified": true,
                "source": {"name": "main.rs", "path": "/src/main.rs"},
                "line": 4
            }
        }),
        "the trap left at line 4 is announced under its id"
    );
}

/// One deletion fails and another succeeds. The response still lists each requested
/// breakpoint as it stands, because the table and the debuggee have already changed.
#[test]
fn a_partial_delete_reports_the_breakpoints_that_remain()
{
    const BASE: u64 = 0x4_0000_0000;
    const LINE_4: u64 = BASE + 0x1000;
    const LINE_9: u64 = BASE + 0x1100;
    const LINE_12: u64 = BASE + 0x1200;
    let (path, bytes) = line_table_executable(BASE, &[(4, LINE_4), (9, LINE_9), (12, LINE_12)]);
    let _file = RemoveFile(path.clone());
    let mut registers = arm64_registers();
    registers.pc = Address::new(LINE_9);
    let mock = MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(THREAD, registers)
        .with_region(Address::new(BASE), "r-x", bytes)
        .with_image(LoadedImage {
            path,
            load_address: Address::new(BASE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        });
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine(&mock, None));
    let mut seq = 1;
    let mut send = |server: &mut Server, command: &str, arguments: Value| {
        let mut request = json!({"seq": seq, "type": "request", "command": command});
        if !arguments.is_null() {
            request["arguments"] = arguments;
        }
        seq += 1;
        server
            .handle_frame(&serde_json::to_vec(&request).expect("request"))
            .expect(command);
    };
    let source = json!({"path": "/src/main.rs"});
    send(&mut server, "initialize", json!({"adapterID": "ferros"}));
    send(&mut server, "launch", json!({"program": "/bin/prog", "stopOnEntry": true}));
    send(&mut server, "configurationDone", Value::Null);
    send(
        &mut server,
        "setBreakpoints",
        json!({"source": source, "breakpoints": [{"line": 4}, {"line": 9}, {"line": 12}]}),
    );
    let planted_messages = frames(&output);
    let planted = response(&planted_messages, "setBreakpoints");
    assert_eq!(planted["success"], true, "{planted}");
    let planted_rows = planted["body"]["breakpoints"].as_array().expect("breakpoints");
    assert!(
        planted_rows.iter().all(|row| row["verified"] == true),
        "each line resolved to a trap: {planted}"
    );

    mock.fail_next(MockCallKind::WriteMemory, BackendError::InvalidState("restore failed".into()));
    send(
        &mut server,
        "setBreakpoints",
        json!({"source": source, "breakpoints": [{"line": 9}]}),
    );
    let messages = frames(&output);
    let updated = messages
        .iter()
        .rev()
        .find(|message| message["command"] == "setBreakpoints")
        .expect("second setBreakpoints");
    assert_eq!(updated["success"], true, "{updated}");
    assert_eq!(
        updated["body"]["breakpoints"],
        json!([{
            "id": 2,
            "verified": true,
            "source": {"name": "main.rs", "path": "/src/main.rs"},
            "line": 9
        }]),
        "{updated}"
    );
    assert_failed_removal_announced(&messages[planted_messages.len()..]);
    let trap = ferros_core::arch::Arm64::TRAP_INSTRUCTION.to_vec();
    assert_eq!(
        mock.peek_memory(Address::new(LINE_4), 4).expect("line 4"),
        trap,
        "the deletion that failed left its trap"
    );
    assert_eq!(
        mock.peek_memory(Address::new(LINE_12), 4).expect("line 12"),
        vec![0x1F; 4],
        "the deletion that succeeded restored the instruction"
    );
    assert_eq!(
        mock.peek_memory(Address::new(LINE_9), 4).expect("line 9"),
        trap,
        "the breakpoint the client kept is still planted"
    );
}

/// A frame-pointer chain of `depth` records. The innermost registers point at the
/// first record; each record's saved link is inside the executable region at [`CODE`].
fn chained_stack(depth: usize) -> MockBackend
{
    const STACK: u64 = 0x7_0000_0000;
    let mut stack = vec![0u8; depth * 16];
    for frame in 0..depth {
        let saved_fp = if frame + 1 == depth {
            0
        } else {
            STACK + (u64::try_from(frame).expect("frame") + 1) * 16
        };
        let at = frame * 16;
        stack[at..at + 8].copy_from_slice(&saved_fp.to_le_bytes());
        stack[at + 8..at + 16].copy_from_slice(&(CODE + 4).to_le_bytes());
    }
    let mut registers = arm64_registers();
    registers.pc = Address::new(CODE);
    registers.sp = Address::new(STACK);
    registers.fp = Address::new(STACK);
    mock()
        .with_thread(THREAD, registers)
        .with_region(Address::new(STACK), "rw-", stack)
}

/// A finished unwind reports `totalFrames`. An unwind that fills the 256-frame cap
/// omits it, so a client keeps paging instead of treating the cap as the end.
#[test]
fn stack_trace_omits_total_frames_when_the_unwind_fills_the_cap()
{
    let short = serve(
        engine(&mock(), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("stackTrace", json!({"threadId": 7})),
            ("disconnect", Value::Null),
        ]),
    );
    let trace = response(&short, "stackTrace");
    assert_eq!(trace["success"], true, "{trace}");
    let frames = trace["body"]["stackFrames"].as_array().expect("frames");
    assert!(frames.len() < 256, "the short stack is a finished unwind: {frames:?}");
    assert_eq!(trace["body"]["totalFrames"], frames.len(), "{trace}");

    // Deeper than the cap, so the unwind stops because it filled the budget.
    let deep = serve(
        engine(&chained_stack(300), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("stackTrace", json!({"threadId": 7, "startFrame": 0, "levels": 10})),
            ("stackTrace", json!({"threadId": 7})),
            ("disconnect", Value::Null),
        ]),
    );
    let traces: Vec<_> = deep.iter().filter(|message| message["command"] == "stackTrace").collect();
    assert_eq!(traces.len(), 2, "{deep:#?}");
    assert_eq!(traces[0]["success"], true, "{:?}", traces[0]);
    assert_eq!(traces[0]["body"]["stackFrames"].as_array().expect("page").len(), 10);
    assert!(
        traces[0]["body"].get("totalFrames").is_none(),
        "a capped unwind does not report the cap as the total: {:?}",
        traces[0]
    );
    assert_eq!(
        traces[1]["body"]["stackFrames"].as_array().expect("all").len(),
        256,
        "the cap still bounds one unwind: {:?}",
        traces[1]
    );
    assert!(traces[1]["body"].get("totalFrames").is_none(), "{:?}", traces[1]);
}

/// Pages past the first 256 frames return frames (issue #530): the unwind budget
/// covers `startFrame + levels`. The page that reaches the end of the stack reports
/// `totalFrames`; a page past the end of the stack is empty.
#[test]
fn stack_trace_pages_past_the_first_256_frames()
{
    let deep = serve(
        engine(&chained_stack(300), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("stackTrace", json!({"threadId": 7, "startFrame": 0, "levels": 512})),
            ("stackTrace", json!({"threadId": 7, "startFrame": 256, "levels": 20})),
            ("stackTrace", json!({"threadId": 7, "startFrame": 256})),
            ("stackTrace", json!({"threadId": 7, "startFrame": 5000, "levels": 20})),
            ("disconnect", Value::Null),
        ]),
    );
    let traces: Vec<_> = deep.iter().filter(|message| message["command"] == "stackTrace").collect();
    assert_eq!(traces.len(), 4, "{deep:#?}");
    for trace in &traces {
        assert_eq!(trace["success"], true, "{trace}");
    }
    let page = |trace: &Value| trace["body"]["stackFrames"].as_array().expect("frames").clone();
    let whole = page(traces[0]);
    let total = whole.len();
    assert!(total > 256, "deeper than the first page: {total}");
    assert_eq!(traces[0]["body"]["totalFrames"], total, "{:?}", traces[0]);

    let second = page(traces[1]);
    assert_eq!(second.len(), 20, "{:?}", traces[1]);
    assert_eq!(traces[1]["body"]["totalFrames"], total, "{:?}", traces[1]);

    let rest = page(traces[2]);
    assert_eq!(rest.len(), total - 256, "{:?}", traces[2]);
    assert_eq!(traces[2]["body"]["totalFrames"], total, "{:?}", traces[2]);

    assert!(page(traces[3]).is_empty(), "past the end of the stack: {:?}", traces[3]);
}

/// A stack deeper than the 4096-frame unwind cap: the page just below the cap returns
/// frames without `totalFrames`, and the page at the cap is empty because the unwind
/// stopped there, so the client's paging ends. `totalFrames` is never reported.
#[test]
fn stack_trace_page_at_the_unwind_cap_is_empty()
{
    let deep = serve(
        engine(&chained_stack(4200), None),
        requests(vec![
            ("initialize", json!({"adapterID": "ferros"})),
            ("launch", json!({"program": "/bin/prog", "stopOnEntry": true})),
            ("configurationDone", Value::Null),
            ("stackTrace", json!({"threadId": 7, "startFrame": 4076, "levels": 20})),
            ("stackTrace", json!({"threadId": 7, "startFrame": 4096, "levels": 20})),
            ("disconnect", Value::Null),
        ]),
    );
    let traces: Vec<_> = deep.iter().filter(|message| message["command"] == "stackTrace").collect();
    assert_eq!(traces.len(), 2, "{deep:#?}");
    let page = |trace: &Value| trace["body"]["stackFrames"].as_array().expect("frames").clone();
    assert_eq!(traces[0]["success"], true, "{:?}", traces[0]);
    assert_eq!(page(traces[0]).len(), 20, "frames below the cap: {:?}", traces[0]);
    assert!(traces[0]["body"].get("totalFrames").is_none(), "{:?}", traces[0]);
    assert_eq!(traces[1]["success"], true, "{:?}", traces[1]);
    assert!(page(traces[1]).is_empty(), "the cap ends the stack: {:?}", traces[1]);
    assert!(traces[1]["body"].get("totalFrames").is_none(), "{:?}", traces[1]);
}

/// Once a step has stopped the step is over, and a breakpoint edit runs: the
/// controller refuses edits only while the step it started still runs.
#[test]
fn a_breakpoint_edit_after_a_step_stops_succeeds()
{
    let mock = mock();
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine(&mock, None));
    let mut seq = 1;
    let mut send = |server: &mut Server, command: &str, arguments: Value| {
        let mut request = json!({"seq": seq, "type": "request", "command": command});
        if !arguments.is_null() {
            request["arguments"] = arguments;
        }
        seq += 1;
        server
            .handle_frame(&serde_json::to_vec(&request).expect("request"))
            .expect(command);
    };
    send(&mut server, "initialize", json!({"adapterID": "ferros"}));
    send(&mut server, "launch", json!({"program": "/bin/prog", "stopOnEntry": true}));
    send(&mut server, "configurationDone", Value::Null);
    send(&mut server, "next", json!({"threadId": 7}));

    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !events(&frames(&output), "stopped")
        .iter()
        .any(|event| event["body"]["reason"] == "step")
    {
        assert!(Instant::now() < deadline, "the step never stopped: {:#?}", frames(&output));
        server.forward_events().expect("forward");
        std::thread::sleep(Duration::from_millis(5));
    }

    send(
        &mut server,
        "setBreakpoints",
        json!({"source": {"path": "/src/main.rs"}, "breakpoints": [{"line": 4}]}),
    );
    let messages = frames(&output);
    let set = response(&messages, "setBreakpoints");
    assert_eq!(set["success"], true, "{set}");
    send(&mut server, "disconnect", Value::Null);
}

/// `scopes` ignores only `NoDebugInfo` when counting statics: if the debuggee resumes
/// (or exits) before the statics count is read, the state error is returned rather than
/// handing out scope handles.
#[test]
fn scopes_propagates_non_no_debug_info_statics_error()
{
    let (mock, _file) = mock_without_debug_info();
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine(&mock, None));
    let mut seq = 1;
    let mut send = |server: &mut Server, command: &str, arguments: Value| {
        let mut request = json!({"seq": seq, "type": "request", "command": command});
        if !arguments.is_null() {
            request["arguments"] = arguments;
        }
        seq += 1;
        server
            .handle_frame(&serde_json::to_vec(&request).expect("request"))
            .expect(command);
    };
    send(&mut server, "initialize", json!({"adapterID": "ferros"}));
    send(&mut server, "launch", json!({"program": "/bin/prog", "stopOnEntry": true}));
    send(&mut server, "configurationDone", Value::Null);
    send(&mut server, "stackTrace", json!({"threadId": 7, "levels": 1}));

    // Resume the debuggee right after `scopes` samples status, so the frame handle is
    // still valid when `static_nodes_stamped(0, 0)` runs against a running session.
    server.after_status = Some(Box::new(|controller| {
        controller.resume(ferros_controller::ResumeMode::Continue).expect("resume");
    }));
    send(&mut server, "scopes", json!({"frameId": 1}));

    let messages = frames(&output);
    let scopes = response(&messages, "scopes");
    assert_eq!(
        scopes["success"], false,
        "scopes must fail when statics_total hits a state error: {scopes}"
    );
    assert!(
        scopes.get("body").is_none(),
        "a failed scopes response must not return handles: {scopes}"
    );
    send(&mut server, "disconnect", Value::Null);
}

/// The raw frames of a failed request, a response with a queued event, and a later
/// response are byte-for-byte what the server wrote before `Server::write` stopped cloning
/// each message to number it (#994). The `initialize` body is checked only for its framing,
/// so adding a capability does not break this test.
#[test]
fn written_frames_are_byte_identical()
{
    let output = Shared::default();
    Server::new(Box::new(output.clone()), engine(&mock(), None))
        .serve(Cursor::new(requests(vec![
            ("bogus", Value::Null),
            ("initialize", json!({"adapterID": "ferros"})),
            ("threads", Value::Null),
        ])))
        .expect("serve");
    let bytes = output.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let mut reader = Cursor::new(bytes.clone());
    let mut payloads = Vec::new();
    while let Some(payload) = read_frame(&mut reader).expect("a frame") {
        payloads.push(String::from_utf8(payload).expect("UTF-8"));
    }
    let mut framed = Vec::new();
    for payload in &payloads {
        write!(framed, "Content-Length: {}\r\n\r\n{payload}", payload.len()).unwrap();
    }
    assert_eq!(framed, bytes, "every frame is a Content-Length header and its payload");
    assert_eq!(payloads.len(), 4, "{payloads:#?}");
    assert_eq!(
        payloads[0],
        r#"{"type":"response","seq":1,"request_seq":1,"success":false,"command":"bogus","message":"unsupported request: bogus"}"#
    );
    assert!(
        payloads[1]
            .starts_with(r#"{"type":"response","seq":2,"request_seq":2,"success":true,"command":"initialize","body":{"#),
        "{}",
        payloads[1]
    );
    assert_eq!(payloads[2], r#"{"type":"event","seq":3,"event":"initialized"}"#);
    assert_eq!(
        payloads[3],
        r#"{"type":"response","seq":4,"request_seq":3,"success":true,"command":"threads","body":{"threads":[]}}"#
    );
}

#[test]
fn wait_failed_and_wait_stopped_report_accurate_console_messages()
{
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine(&mock(), None));
    server
        .forward(ferros_controller::ControllerEvent::WaitStopped(
            ferros_core::DebuggerError::NotRunning,
        ))
        .expect("forward WaitStopped");
    server
        .forward(ferros_controller::ControllerEvent::WaitFailed(
            ferros_core::DebuggerError::NotRunning,
        ))
        .expect("forward WaitFailed");

    let messages = frames(&output);
    let console: Vec<&str> = messages
        .iter()
        .filter(|msg| msg["type"] == "event" && msg["event"] == "output")
        .filter_map(|msg| msg["body"]["output"].as_str())
        .collect();
    assert_eq!(console.len(), 2, "{console:#?}");
    assert!(
        console[0].contains("the program is stopped") && !console[0].contains("no longer be followed"),
        "WaitStopped must say stopped, not lost: {:?}",
        console[0]
    );
    assert!(
        console[1].contains("can no longer be followed"),
        "WaitFailed must say can no longer be followed: {:?}",
        console[1]
    );
}

/// Each notice is one line on the debug console, where the message it goes with is: after the
/// `launch` response, before `stopped`, and after the `variables` of `Locals`. The next stop
/// and the next read do not repeat it.
#[test]
fn notices_are_console_output_once_per_session()
{
    use crate::notices::tests::{FRAME, PROCESS, STOP, attach};

    let (session, mock, _image) = crate::repl::tests::dwarf_session();
    for _ in 0..2 {
        mock.script(MockStop::new(StopEvent::Signal {
            thread: THREAD,
            signal: 11,
        }));
    }
    let mut session = Some(session);
    let engine: Engine = Box::new(move || Ok((session.take().expect("one launch"), None)));
    let output = Shared::default();
    let mut server = Server::new(Box::new(output.clone()), engine);
    server.after_start = Some(Box::new(|controller| attach(controller)));
    let mut request = |command: &str, arguments: Value| {
        let request = json!({"seq": 1, "type": "request", "command": command, "arguments": arguments});
        server.handle_frame(&serde_json::to_vec(&request).unwrap()).expect("serve");
        server.forward_events().expect("forward");
    };
    // `threads` only pumps the events until the stop is written.
    let mut stops = 0;
    let mut wait_stop = |request: &mut dyn FnMut(&str, Value)| {
        stops += 1;
        let deadline = Instant::now() + Duration::from_secs(10);
        while events(&frames(&output), "stopped").len() < stops {
            assert!(Instant::now() < deadline, "the scripted stop never arrived");
            std::thread::sleep(Duration::from_millis(2));
            request("threads", Value::Null);
        }
    };
    request("launch", json!({"program": "/bin/prog"}));
    request("configurationDone", Value::Null);
    wait_stop(&mut request);
    // The last `command` response's field at `pointer`.
    let last = |command: &str, pointer: &str| {
        let messages = frames(&output);
        let response = messages.iter().rfind(|message| message["command"] == command);
        response
            .and_then(|response| response.pointer(pointer))
            .cloned()
            .expect("an id")
    };
    let read_locals = |request: &mut dyn FnMut(&str, Value)| {
        request("stackTrace", json!({"threadId": 7, "levels": 1}));
        request("scopes", json!({"frameId": last("stackTrace", "/body/stackFrames/0/id")}));
        let locals = last("scopes", "/body/scopes/0/variablesReference");
        request("variables", json!({"variablesReference": locals}));
    };
    read_locals(&mut request);
    request("continue", json!({"threadId": 7}));
    wait_stop(&mut request);
    read_locals(&mut request);

    let messages = frames(&output);
    let read: Vec<&Value> = messages.iter().filter(|message| message["command"] == "variables").collect();
    assert_eq!(read.len(), 2);
    assert!(
        read.iter().all(|read| read["body"]["variables"][0]["name"] == "x"),
        "{read:#?}"
    );
    let console: Vec<&Value> = events(&messages, "output").into_iter().map(|event| &event["body"]).collect();
    let line = |text: &str| json!({"category": "console", "output": format!("{text}\n")});
    assert_eq!(console, [&line(PROCESS), &line(STOP), &line(FRAME)], "{messages:#?}");
    let at = |text: &str| position(&messages, |message| message["body"]["output"] == format!("{text}\n"));
    let answered = |command: &str| position(&messages, |message| message["command"] == command);
    assert_eq!(at(PROCESS), answered("launch") + 1);
    assert_eq!(at(STOP) + 1, position(&messages, |message| message["event"] == "stopped"));
    assert_eq!(at(FRAME), answered("variables") + 1);
}
