//! The request loop against the scripted `MockBackend`.

use std::io::{self, Cursor, Write};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ferros_controller::ResumeMode;
use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Address, LaunchSpec, ProcessId, Session, StopEvent, ThreadId};
use serde_json::{Value, json};

use super::wire::Framing;
use crate::repl::{Debugger, Target, TerminalSignals};

const THREAD: ThreadId = ThreadId::new(7);
const SIGNALS: TerminalSignals = TerminalSignals {
    suppress_on_continue: &[2, 18],
    background_io: &[21, 22],
};

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(0x1_0000);
    MockBackend::new().with_pid(ProcessId::new(42)).with_thread(THREAD, registers)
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

#[test]
fn aliases_and_thread_id_work_over_rpc()
{
    let stack_addr = 0x3_0000_u64;
    let mut regs = arm64_registers();
    regs.pc = Address::new(0x1_0000);
    regs.fp = Address::new(stack_addr);
    regs.sp = Address::new(stack_addr);
    let mut stack = vec![0u8; 64];
    stack[8..16].copy_from_slice(&0x1_0004_u64.to_le_bytes());
    let mock = mock()
        .with_region(Address::new(0x1_0000), "r-x", vec![0; 32])
        .with_region(Address::new(stack_addr), "rw-", stack)
        .with_thread(ThreadId::new(19), regs);
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"f","params":{"args":"0"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"thread","params":{"args":"--id 19"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"p","params":{"args":"missing"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":4,"method":"fin"}"#,
        "\n",
    );
    let (ok, lines) = serve(&mock, Framing::JsonRpc, input);
    assert!(ok);
    let reply = |id: u64| {
        lines
            .iter()
            .find(|line| line["id"] == id)
            .unwrap_or_else(|| panic!("no reply {id}: {lines:#?}"))
    };
    assert_eq!(reply(1)["result"]["type"], "frame_selected");
    assert_eq!(reply(2)["result"]["type"], "thread_selected");
    assert_eq!(reply(2)["result"]["data"]["thread_id"], 19);
    assert_eq!(reply(3)["error"]["data"]["code"], "invalid_argument");
    assert_eq!(reply(4)["result"]["type"], "status", "{lines:#?}");
    assert_eq!(reply(4)["result"]["data"]["state"], "running", "{lines:#?}");
}

/// `continue` answers `running` at once; the stop follows as a notification, after the
/// `continued` and after the answer. `quit`'s kill is its answer, not an `exited` event.
#[test]
fn continue_answers_running_and_the_stop_is_an_event()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    let mut debugger = debugger(&mock);
    let out = Shared::default();
    let mut sink = out.clone();
    let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
    state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"continue"}"#);
    pump_until(&mut state, &out, |line| line["method"] == "event/stopped");
    assert!(state.serve(r#"{"jsonrpc":"2.0","id":2,"method":"quit"}"#));
    let lines = out.lines();
    let methods: Vec<String> = lines.iter().map(label).collect();
    assert_eq!(
        methods,
        vec!["event/continued", "reply 1", "event/stopped", "reply 2"],
        "{lines:#?}"
    );
    assert_eq!(lines[1]["result"]["data"]["state"], "running");
    assert_eq!(lines[1]["result"]["data"]["at_entry"], false);
    assert_eq!(lines[2]["params"]["reason"], "signal");
    assert_eq!(lines[2]["params"]["signal"], 30);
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

/// An output buffer the test reads while the loop writes to it.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Shared
{
    fn lines(&self) -> Vec<Value>
    {
        written(&self.0.lock().expect("buffer"))
    }
}

impl Write for Shared
{
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize>
    {
        self.0.lock().expect("buffer").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()>
    {
        Ok(())
    }
}

/// A debugger over `mock`, stopped at its entry.
fn debugger(mock: &MockBackend) -> Debugger
{
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    Debugger::start(session, Target::Launch(LaunchSpec::new("/bin/prog")), SIGNALS, None)
        .expect("start")
        .0
}

/// The parsed lines in `out`.
fn written(out: &[u8]) -> Vec<Value>
{
    std::str::from_utf8(out)
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}")))
        .collect()
}

/// A JSON-RPC line's event method, or `reply <id>`.
fn label(line: &Value) -> String
{
    match &line["method"] {
        Value::String(method) => method.clone(),
        _ => format!("reply {}", line["id"]),
    }
}

/// Pump `state`'s events until `done` holds for a written line, for at most five seconds.
fn pump_until(state: &mut super::Loop<'_>, out: &Shared, done: impl Fn(&Value) -> bool)
{
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        state.pump_events(false);
        if out.lines().iter().any(&done) {
            return;
        }
        assert!(Instant::now() < deadline, "not written: {:#?}", out.lines());
        thread::sleep(Duration::from_millis(5));
    }
}

/// An `interrupt` notification gets no reply, so its stop is a `stopped` event.
#[test]
fn an_interrupt_notification_stop_is_an_event()
{
    let mock = mock();
    let mut debugger = debugger(&mock);
    let out = Shared::default();
    let mut sink = out.clone();
    let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
    state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"continue"}"#);
    state.serve(r#"{"jsonrpc":"2.0","method":"interrupt"}"#);
    pump_until(&mut state, &out, |line| line["method"] == "event/stopped");
    let lines = out.lines();
    assert!(
        lines.iter().all(|line| line.get("id").is_none() || line["id"] == 1),
        "{lines:#?}"
    );
}

/// A `kill` notification gets no reply, so its exit is an `exited` event.
#[test]
fn a_kill_notification_exit_is_an_event()
{
    let mock = mock();
    let mut debugger = debugger(&mock);
    let out = Shared::default();
    let mut sink = out.clone();
    let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
    state.serve(r#"{"jsonrpc":"2.0","method":"kill"}"#);
    pump_until(&mut state, &out, |line| line["method"] == "event/exited");
    let lines = out.lines();
    assert!(lines.iter().all(|line| line.get("id").is_none()), "{lines:#?}");
}

/// A notification with bad `params` is not answered, not even with an error.
#[test]
fn a_rejected_notification_gets_no_error()
{
    let (ok, lines) = serve(
        &mock(),
        Framing::JsonRpc,
        "{\"jsonrpc\":\"2.0\",\"method\":\"break\",\"params\":7}\n",
    );
    assert!(ok);
    assert!(lines.is_empty(), "{lines:#?}");
    for line in ["{\"jsonrpc\":\"2.0\",\"method\":123}\n", "{\"jsonrpc\":\"2.0\"}\n"] {
        let (ok, lines) = serve(&mock(), Framing::JsonRpc, line);
        assert!(ok);
        assert!(lines.is_empty(), "{line}: {lines:#?}");
    }
}

/// A stop published before a request is read is written before that request's reply.
#[test]
fn a_stop_published_before_a_request_precedes_its_reply()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    let mut debugger = debugger(&mock);
    debugger.controller.resume(ResumeMode::Continue).expect("resume");
    let deadline = Instant::now() + Duration::from_secs(5);
    while debugger.controller.status().expect("status").running {
        assert!(Instant::now() < deadline, "the scripted stop never came");
        thread::sleep(Duration::from_millis(5));
    }
    let out = Shared::default();
    let mut sink = out.clone();
    let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
    state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"status"}"#);
    let lines: Vec<String> = out.lines().iter().map(label).collect();
    assert_eq!(lines, vec!["event/continued", "event/stopped", "reply 1"]);
}

/// A breakpoint edit during a step that does not stop fails at once, so a following
/// `interrupt` is served and answered with its stop.
#[test]
fn an_edit_during_a_step_does_not_block_the_loop()
{
    let mock = mock();
    let mut debugger = debugger(&mock);
    let (done, finished) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let out = Shared::default();
            let mut sink = out.clone();
            let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
            state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"stepi"}"#);
            state.serve(r#"{"jsonrpc":"2.0","id":2,"method":"break","params":["*0x10000"]}"#);
            state.serve(r#"{"jsonrpc":"2.0","id":3,"method":"interrupt"}"#);
            pump_until(&mut state, &out, |line| line["id"] == 3);
            let _ = done.send(out.lines());
            // Release the step so the worker is not left holding the edit.
            let _ = state.debugger.controller.interrupt();
        });
        let lines = finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the loop blocked on the edit");
        let reply = |id: u64| {
            lines
                .iter()
                .find(|line| line["id"] == id)
                .unwrap_or_else(|| panic!("no reply {id}: {lines:#?}"))
        };
        assert_eq!(reply(1)["result"]["data"]["state"], "running");
        assert_eq!(reply(2)["error"]["data"]["code"], "not_stopped");
        assert_eq!(reply(3)["result"]["type"], "stop");
    });
}

/// Mutating `catch` commands during a step fail at once instead of deadlocking the RPC
/// loop, while a bare `catch` status query still succeeds and `interrupt` is still served.
#[test]
fn catch_edit_during_a_step_does_not_block_the_loop()
{
    let mock = mock();
    let mut debugger = debugger(&mock);
    let (done, finished) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let out = Shared::default();
            let mut sink = out.clone();
            let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
            state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"stepi"}"#);
            state.serve(r#"{"jsonrpc":"2.0","id":2,"method":"catch"}"#);
            state.serve(r#"{"jsonrpc":"2.0","id":3,"method":"catch","params":["panic"]}"#);
            state.serve(r#"{"jsonrpc":"2.0","id":4,"method":"catch","params":["panic off"]}"#);
            state.serve(r#"{"jsonrpc":"2.0","id":5,"method":"interrupt"}"#);
            pump_until(&mut state, &out, |line| line["id"] == 5);
            let _ = done.send(out.lines());
            let _ = state.debugger.controller.interrupt();
        });
        let lines = finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the loop blocked on a catch edit during step");
        let reply = |id: u64| {
            lines
                .iter()
                .find(|line| line["id"] == id)
                .unwrap_or_else(|| panic!("no reply {id}: {lines:#?}"))
        };
        assert_eq!(reply(1)["result"]["data"]["state"], "running");
        assert_eq!(reply(2)["result"]["type"], "catch");
        assert_eq!(reply(2)["result"]["data"]["panic"], false);
        assert_eq!(reply(3)["error"]["data"]["code"], "not_stopped");
        assert_eq!(reply(4)["error"]["data"]["code"], "not_stopped");
        assert_eq!(reply(5)["result"]["type"], "stop");
    });
}

/// A `BufRead` fed by a channel, so tests can keep stdin open while waiting for async
/// controller events.
struct ChannelReader
{
    lines: mpsc::Receiver<String>,
    buf: Vec<u8>,
    pos: usize,
}

impl io::Read for ChannelReader
{
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize>
    {
        let avail = io::BufRead::fill_buf(self)?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        io::BufRead::consume(self, n);
        Ok(n)
    }
}

impl io::BufRead for ChannelReader
{
    fn fill_buf(&mut self) -> io::Result<&[u8]>
    {
        if self.pos >= self.buf.len() {
            match self.lines.recv() {
                Ok(line) => {
                    self.buf = line.into_bytes();
                    self.pos = 0;
                }
                Err(_) => return Ok(&[]),
            }
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amt: usize)
    {
        self.pos += amt;
    }
}

/// `rpc::run` wakes up and emits `event/stopped` while stdin stays open and silent, and
/// exits cleanly when stdin closes.
#[test]
fn rpc_run_wakes_on_controller_event_while_stdin_is_idle()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    mock.hold_scripted_stops(usize::MAX);

    let mut debugger = debugger(&mock);
    let (in_tx, in_rx) = mpsc::channel();
    let reader = ChannelReader {
        lines: in_rx,
        buf: Vec::new(),
        pos: 0,
    };
    let out = Shared::default();
    let mut sink = out.clone();
    let flag = AtomicBool::new(false);

    let (done_tx, done_rx) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let ok = super::run(&mut debugger, Framing::JsonRpc, reader, &mut sink, &flag);
            let _ = done_tx.send(ok);
        });

        in_tx
            .send("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"continue\"}\n".to_owned())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !out.lines().iter().any(|line| line["id"] == 1) {
            assert!(Instant::now() < deadline, "continue reply never arrived");
            thread::sleep(Duration::from_millis(2));
        }

        // Stdin stays open and sends nothing; releasing the stop must wake `rpc::run`.
        mock.hold_scripted_stops(0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !out.lines().iter().any(|line| line["method"] == "event/stopped") {
            assert!(
                Instant::now() < deadline,
                "event/stopped never arrived while stdin was idle: {:#?}",
                out.lines()
            );
            thread::sleep(Duration::from_millis(2));
        }

        // Closing stdin ends `rpc::run` cleanly.
        drop(in_tx);
        let ok = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("rpc::run did not exit on stdin EOF");
        assert!(ok);
    });
}

/// Request ids of [`structured_arguments_run_the_typed_command`] that fail, and a part of
/// each message.
const ERRORS: &[(u64, &str)] = &[
    (7, "adress"),
    (8, "invalid type"),
    (9, "\"file\" needs \"line\""),
    (10, "one location"),
    (11, "takes no structured arguments"),
    (12, "unknown field `args`"),
    (13, "at least 1"),
    (15, "not both"),
];

/// #664: structured arguments run the same commands as their CLI strings; an unknown
/// field, a wrong type, or an object for a command that takes none is `invalid_argument`.
#[test]
fn structured_arguments_run_the_typed_command()
{
    let mock = mock().with_region(Address::new(0x1_0000), "r-x", vec![0; 16]).with_region(
        Address::new(0x2_0000),
        "rw-",
        b"ferros!!".to_vec(),
    );
    let input = vec![
        r#"{"jsonrpc":"2.0","id":1,"method":"memory","params":{"address":"0x20000","length":6}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"x","params":{"address":131074,"length":2}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"break","params":{"address":"0x10000","hit_condition":{"op":"multiple","count":2}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"disable","params":{"id":1}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"enable","params":{"id":1}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"delete","params":{"id":1}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"memory","params":{"adress":"0x20000"}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"memory","params":{"address":"0x20000","length":"6"}}"#,
        r#"{"jsonrpc":"2.0","id":9,"method":"break","params":{"file":"main.rs"}}"#,
        r#"{"jsonrpc":"2.0","id":10,"method":"break","params":{"function":"f","address":16}}"#,
        r#"{"jsonrpc":"2.0","id":11,"method":"status","params":{"verbose":true}}"#,
        r#"{"jsonrpc":"2.0","id":12,"method":"memory","params":{"args":"0x20000","length":2}}"#,
        r#"{"jsonrpc":"2.0","id":13,"method":"backtrace","params":{"limit":0}}"#,
        r#"{"jsonrpc":"2.0","id":14,"method":"dis","params":{"address":"0x10000","count":1}}"#,
        r#"{"jsonrpc":"2.0","id":15,"method":"disassemble","params":{"address":16,"function":"f"}}"#,
        "",
    ]
    .join("\n");
    let (ok, lines) = serve(&mock, Framing::JsonRpc, &input);
    assert!(ok);
    let reply = |id: u64| {
        lines
            .iter()
            .find(|line| line["id"] == id)
            .unwrap_or_else(|| panic!("no reply {id}: {lines:#?}"))
    };
    let memory = &reply(1)["result"];
    assert_eq!(
        (&memory["type"], &memory["data"]["address"]),
        (&Value::from("memory"), &Value::from("0x20000"))
    );
    assert_eq!(memory["data"]["hex"], "666572726f73", "{memory}");
    assert_eq!(reply(2)["result"]["data"]["hex"], "7272", "{lines:#?}");
    let breakpoint = &reply(3)["result"]["data"];
    assert_eq!(
        breakpoint["location"],
        serde_json::json!({"kind": "address", "address": "0x10000"})
    );
    assert_eq!(breakpoint["hit_condition"], serde_json::json!({"op": "multiple", "count": 2}));
    assert_eq!(reply(4)["result"]["data"], serde_json::json!({"id": 1, "enabled": false}));
    assert_eq!(reply(5)["result"]["data"], serde_json::json!({"id": 1, "enabled": true}));
    assert_eq!(reply(6)["result"]["type"], "breakpoint_deleted");
    let listing = &reply(14)["result"];
    assert_eq!(listing["type"], "disassembly", "{listing}");
    assert_eq!(listing["data"]["instructions"][0]["address"], "0x10000", "{listing}");
    assert_eq!(listing["data"]["instructions"][0]["bytes"], "00000000", "{listing}");
    for &(id, needle) in ERRORS {
        let error = &reply(id)["error"];
        assert_eq!(error["data"]["code"], "invalid_argument", "{id}: {error}");
        let message = error["message"].as_str().expect("message");
        assert!(message.contains(needle), "{id}: {message}");
    }
}

/// Issue #807: `step-filter` is a JSON-lines command and a JSON-RPC method: a bare call
/// reports the level, an argument sets it, and an unknown level is `invalid_argument`.
#[test]
fn step_filter_is_served_over_both_framings()
{
    let (ok, lines) = serve(
        &mock(),
        Framing::Lines,
        "{\"id\":1,\"command\":\"step-filter\"}\n{\"id\":2,\"command\":\"step-filter\",\"args\":\"deps\"}\n",
    );
    assert!(ok);
    assert_eq!(lines[0]["type"], "step_filter", "{lines:#?}");
    assert_eq!(lines[0]["data"]["step_filter"], "std");
    assert_eq!(lines[1]["data"]["step_filter"], "deps");

    let (ok, lines) = serve(
        &mock(),
        Framing::JsonRpc,
        concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"step-filter\",\"params\":[\"off\"]}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"step-filter\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"step-filter\",\"params\":[\"all\"]}\n",
        ),
    );
    assert!(ok);
    assert_eq!(lines[0]["result"]["data"]["step_filter"], "off", "{lines:#?}");
    assert_eq!(lines[1]["result"]["type"], "step_filter");
    assert_eq!(lines[1]["result"]["data"]["step_filter"], "off");
    assert_eq!(lines[2]["error"]["data"]["code"], "invalid_argument");
}

/// Issue #1081: `tasks` and `async_backtrace` are served over both JSON-lines and JSON-RPC,
/// validating text and structured arguments and returning contract v1 payloads.
#[test]
fn async_tasks_and_backtrace_are_served_over_both_framings()
{
    let (ok, lines) = serve(
        &mock(),
        Framing::Lines,
        concat!(
            "{\"id\":1,\"command\":\"tasks\"}\n",
            "{\"id\":2,\"command\":\"tasks\",\"args\":\"extra\"}\n",
            "{\"id\":3,\"command\":\"tasks\",\"args\":{\"verbose\":true}}\n",
            "{\"id\":9,\"command\":\"tasks\",\"args\":{\"chains\":true}}\n",
            "{\"id\":4,\"command\":\"async_backtrace\"}\n",
            "{\"id\":5,\"command\":\"async_backtrace\",\"args\":\"7\"}\n",
            "{\"id\":6,\"command\":\"async_backtrace\",\"args\":{\"task_id\":7}}\n",
            "{\"id\":7,\"command\":\"async_backtrace\",\"args\":{\"id\":7}}\n",
            "{\"id\":8,\"command\":\"async_backtrace\",\"args\":{\"task\":7}}\n",
        ),
    );
    assert!(ok);
    let reply = |id: u64| {
        lines
            .iter()
            .find(|line| line["id"] == id)
            .unwrap_or_else(|| panic!("no reply {id}: {lines:#?}"))
    };
    assert_eq!(reply(1)["command"], "tasks");
    assert_eq!(reply(1)["type"], "async_tasks_list");
    assert_eq!(reply(1)["data"]["runtime"], Value::Null);
    assert_eq!(reply(1)["data"]["tasks"], serde_json::json!([]));
    assert_eq!(reply(9)["type"], "async_task_chains");
    assert!(reply(1)["data"]["diagnostic"].as_str().is_some_and(|d| d.contains("tokio")));

    assert_eq!(reply(2)["error"]["code"], "invalid_argument");
    assert_eq!(reply(3)["error"]["code"], "invalid_argument");
    assert_eq!(reply(4)["error"]["code"], "invalid_argument");
    assert_eq!(reply(5)["error"]["code"], "invalid_argument");
    assert!(reply(5)["error"]["message"].as_str().unwrap().contains("no async task 7"));
    assert_eq!(reply(6)["error"]["code"], "invalid_argument");
    assert!(reply(6)["error"]["message"].as_str().unwrap().contains("no async task 7"));
    assert_eq!(reply(7)["error"]["code"], "invalid_argument");
    assert!(reply(7)["error"]["message"].as_str().unwrap().contains("no async task 7"));
    assert_eq!(reply(8)["error"]["code"], "invalid_argument");
    assert!(
        reply(8)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown field `task`")
    );

    let (ok, lines) = serve(
        &mock(),
        Framing::JsonRpc,
        concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tasks\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"async_backtrace\",\"params\":{\"task_id\":7}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"async_backtrace\",\"params\":[\"0x7\"]}\n",
        ),
    );
    assert!(ok);
    assert_eq!(lines[0]["result"]["version"], 1);
    assert_eq!(lines[0]["result"]["type"], "async_tasks_list");
    assert_eq!(lines[0]["result"]["data"]["tasks"], serde_json::json!([]));
    assert_eq!(lines[1]["error"]["data"]["code"], "invalid_argument");
    assert!(lines[1]["error"]["message"].as_str().unwrap().contains("no async task 7"));
    assert_eq!(lines[2]["error"]["data"]["code"], "invalid_argument");
    assert!(lines[2]["error"]["message"].as_str().unwrap().contains("no async task 7"));
}

#[test]
fn transient_wait_failure_keeps_interrupt_waiting_for_stop()
{
    let mock = mock();
    let mut debugger = debugger(&mock);
    let out = Shared::default();
    let mut sink = out.clone();
    let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
    state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"continue"}"#);
    mock.fail_next(
        ferros_core::backend::mock::MockCallKind::Wait,
        ferros_core::BackendError::Os {
            code: 1,
            message: "transient reply failure".into(),
        },
    );
    state.serve(r#"{"jsonrpc":"2.0","id":2,"method":"interrupt"}"#);
    pump_until(&mut state, &out, |line| line["id"] == 2);
    let lines = out.lines();
    let reply = lines.iter().find(|line| line["id"] == 2).expect("interrupt reply");
    assert_eq!(reply["result"]["type"], "stop", "{lines:#?}");
}

/// The `locals` reply and the stop of a resume carry the engine's notices, in the agent view
/// too.
#[test]
fn replies_and_stops_carry_notices()
{
    use crate::notices::tests::{FRAME, STOP, attach, wire};

    let (session, mock, _image) = crate::repl::tests::dwarf_session();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    let target = Target::Launch(LaunchSpec::new("/bin/prog"));
    let (mut debugger, _) = Debugger::start(session, target, SIGNALS, None).expect("start");
    attach(&debugger.controller);
    let out = Shared::default();
    let mut sink = out.clone();
    let mut state = super::Loop::new(&mut debugger, Framing::JsonRpc, &mut sink);
    state.serve(r#"{"jsonrpc":"2.0","id":1,"method":"locals"}"#);
    state.serve(r#"{"jsonrpc":"2.0","id":2,"method":"continue","params":{"show":["locals"],"view":"agent"}}"#);
    pump_until(&mut state, &out, |line| line["method"] == "event/stopped");
    let lines = out.lines();
    let find = |name: &str| {
        lines
            .iter()
            .find(|line| label(line) == name)
            .unwrap_or_else(|| panic!("no {name}: {lines:#?}"))
    };
    assert_eq!(
        find("reply 1")["result"]["data"]["notices"],
        json!([wire("no_variable_info", FRAME)])
    );
    let stop = &find("event/stopped")["params"];
    assert_eq!(stop.get("terminal"), None, "the agent view");
    assert_eq!(
        stop["notices"],
        json!([wire("source_stale", STOP), wire("no_variable_info", FRAME)])
    );
}
