//! The request loop against the scripted `MockBackend`.

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Address, LaunchSpec, ProcessId, Session, StopEvent, ThreadId};
use serde_json::Value;

use super::wire::Framing;
use crate::repl::{Debugger, Target, TerminalSignals};

const THREAD: ThreadId = ThreadId(7);
const SIGNALS: TerminalSignals = TerminalSignals {
    suppress_on_continue: &[2, 18],
    background_io: &[21, 22],
};

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(0x1_0000);
    MockBackend::new().with_pid(ProcessId(42)).with_thread(THREAD, registers)
}

/// Run the loop over `input` and return its success and every line it wrote, parsed.
fn serve(mock: &MockBackend, framing: Framing, input: &str) -> (bool, Vec<Value>)
{
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let (mut debugger, _) =
        Debugger::start(session, Target::Launch(LaunchSpec::new("/bin/prog")), SIGNALS, None).expect("start");
    let mut out = Vec::new();
    let ok = super::run(
        &mut debugger,
        framing,
        Cursor::new(input.as_bytes().to_vec()),
        &mut out,
        &AtomicBool::new(false),
    );
    let text = String::from_utf8(out).expect("utf-8");
    let lines = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}")))
        .collect();
    (ok, lines)
}

#[test]
fn a_malformed_line_is_a_parse_error_and_the_loop_goes_on()
{
    let (ok, lines) = serve(
        &mock(),
        Framing::JsonRpc,
        "{oops\n\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"status\"}\n",
    );
    assert!(ok);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(lines[0]["id"], Value::Null);
    assert_eq!(lines[0]["error"]["code"], -32700);
    assert_eq!(lines[0]["error"]["data"]["code"], "parse_error");
    assert_eq!(lines[1]["id"], 1);
    assert_eq!(lines[1]["result"]["type"], "status");
    assert_eq!(lines[1]["result"]["data"]["state"], "stopped");
}

#[test]
fn json_lines_echo_ids_and_name_the_canonical_command()
{
    let (ok, lines) = serve(
        &mock(),
        Framing::Lines,
        "{\"id\":\"a\",\"command\":\"info-breakpoints\"}\n{\"id\":2,\"command\":\"nope\"}\n",
    );
    assert!(ok, "failed requests are reported in band");
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(
        (&lines[0]["kind"], &lines[0]["id"], &lines[0]["command"]),
        (&Value::from("response"), &Value::from("a"), &Value::from("breakpoints"))
    );
    assert_eq!(
        (&lines[1]["kind"], &lines[1]["id"], &lines[1]["error"]["code"]),
        (&Value::from("error"), &Value::from(2), &Value::from("unknown_command"))
    );
}

/// `continue` answers `running` at once; the stop follows as a notification, after the
/// `continued` and after the answer.
#[test]
fn continue_answers_running_and_the_stop_is_an_event()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    let (ok, lines) = serve(
        &mock,
        Framing::JsonRpc,
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"continue\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"quit\"}\n",
    );
    assert!(ok);
    let methods: Vec<String> = lines
        .iter()
        .map(|line| match &line["method"] {
            Value::String(method) => method.clone(),
            _ => format!("reply {}", line["id"]),
        })
        .collect();
    let continued = methods.iter().position(|m| m == "event/continued").expect("continued");
    let answer = methods.iter().position(|m| m == "reply 1").expect("answer");
    assert!(continued < answer, "{methods:?}");
    assert_eq!(lines[answer]["result"]["data"]["state"], "running");
    assert_eq!(lines[answer]["result"]["data"]["at_entry"], false);
    let stopped = methods.iter().position(|m| m == "event/stopped");
    // The stop may come after `quit` was read; it is reported either way, before quit's
    // answer, unless quit killed the program first.
    if let Some(stopped) = stopped {
        assert!(answer < stopped, "{methods:?}");
        assert_eq!(lines[stopped]["params"]["reason"], "signal");
        assert_eq!(lines[stopped]["params"]["signal"], 30);
    }
    assert_eq!(methods.last().map(String::as_str), Some("reply 2"), "{methods:?}");
    assert!(
        !methods.iter().any(|m| m == "event/exited"),
        "quit's kill is its answer: {methods:?}"
    );
}

/// A JSON-RPC notification runs and gets no answer, not even an error.
#[test]
fn notifications_get_no_answer()
{
    let (ok, lines) = serve(
        &mock(),
        Framing::JsonRpc,
        "{\"jsonrpc\":\"2.0\",\"method\":\"nope\"}\n{\"jsonrpc\":\"2.0\",\"method\":\"status\"}\n",
    );
    assert!(ok);
    assert!(lines.is_empty(), "{lines:#?}");
}

/// The end of input releases the process (a launched one is killed) without an `exited`
/// event for that kill.
#[test]
fn end_of_input_kills_the_launched_process_quietly()
{
    let mock = mock();
    let (ok, lines) = serve(&mock, Framing::Lines, "");
    assert!(ok);
    assert!(lines.is_empty(), "{lines:#?}");
    assert_eq!(mock.state(), ferros_core::backend::mock::MockState::NoProcess);
    assert!(
        mock.calls()
            .iter()
            .any(|call| call.kind() == ferros_core::backend::mock::MockCallKind::Kill)
    );
}
