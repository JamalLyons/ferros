//! Golden JSON tests of the DAP types: field names are DAP's camelCase spelling.

use ferros_controller::{Output, OutputStream};
use ferros_core::{Address, FaultKind, StopEvent, ThreadId};
use serde_json::json;

use super::events::{core_thread, thread_id};
use super::*;
use crate::tests::golden;

#[test]
fn request_reads_with_and_without_arguments()
{
    let message = ProtocolMessage::from_bytes(
        br#"{"seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"ferros"}}"#,
    )
    .unwrap();
    let ProtocolMessage::Request(request) = message else {
        panic!("a request: {message:?}");
    };
    assert_eq!(request.seq, 1);
    assert_eq!(request.command, "initialize");
    let arguments: InitializeArguments = serde_json::from_value(request.arguments.unwrap()).unwrap();
    assert_eq!(arguments.adapter_id, "ferros");
    assert!(arguments.lines_start_at1 && arguments.columns_start_at1);

    golden(
        &ProtocolMessage::Request(Request {
            seq: 2,
            command: "threads".into(),
            arguments: None,
        }),
        r#"{"type":"request","seq":2,"command":"threads"}"#,
    );
}

#[test]
fn responses_carry_request_seq_and_command()
{
    let request = Request {
        seq: 7,
        command: "frobnicate".into(),
        arguments: None,
    };
    golden(
        &ProtocolMessage::Response(Response::failure(3, &request, "unsupported request: frobnicate")),
        r#"{"type":"response","seq":3,"request_seq":7,"success":false,"command":"frobnicate","message":"unsupported request: frobnicate"}"#,
    );
    golden(
        &ProtocolMessage::Response(Response::success(4, &request, Some(json!({"threads": []})))),
        r#"{"type":"response","seq":4,"request_seq":7,"success":true,"command":"frobnicate","body":{"threads":[]}}"#,
    );
}

#[test]
fn event_envelope()
{
    golden(
        &ProtocolMessage::Event(Event {
            seq: 5,
            event: "initialized".into(),
            body: None,
        }),
        r#"{"type":"event","seq":5,"event":"initialized"}"#,
    );
}

#[test]
fn launch_arguments_ignore_client_keys_and_default_the_rest()
{
    let arguments: LaunchArguments = serde_json::from_value(json!({
        "type": "ferros",
        "request": "launch",
        "name": "Debug hello",
        "program": "/bin/hello",
    }))
    .unwrap();
    assert_eq!(arguments.program, "/bin/hello");
    assert!(arguments.args.is_empty() && arguments.env.is_empty() && arguments.cwd.is_none());
    assert!(!arguments.stop_on_entry);

    let full: LaunchArguments = serde_json::from_value(json!({
        "program": "/bin/hello",
        "args": ["a", "b"],
        "cwd": "/tmp",
        "env": {"KEEP": "1", "DROP": null},
        "stopOnEntry": true,
    }))
    .unwrap();
    assert_eq!(full.args, ["a", "b"]);
    assert_eq!(full.cwd.as_deref(), Some("/tmp"));
    assert_eq!(full.env.get("KEEP"), Some(&Some("1".to_owned())));
    assert_eq!(full.env.get("DROP"), Some(&None));
    assert!(full.stop_on_entry);
}

#[test]
fn disconnect_arguments()
{
    let arguments: DisconnectArguments =
        serde_json::from_value(json!({"terminateDebuggee": false, "suspendDebuggee": true})).unwrap();
    assert_eq!(arguments.terminate_debuggee, Some(false));
    assert_eq!(arguments.suspend_debuggee, Some(true));
    assert_eq!(
        serde_json::from_value::<DisconnectArguments>(json!({})).unwrap(),
        DisconnectArguments::default()
    );
}

#[test]
fn capabilities_state_every_flag()
{
    let capabilities = Capabilities {
        supports_configuration_done_request: true,
        supports_terminate_request: true,
        ..Capabilities::default()
    };
    let json = serde_json::to_value(&capabilities).unwrap();
    assert_eq!(json["supportsConfigurationDoneRequest"], true);
    assert_eq!(json["supportsTerminateRequest"], true);
    assert_eq!(json["supportsStepBack"], false);
    assert_eq!(json["supportsSingleThreadExecutionRequests"], false);
    assert_eq!(json["supportSuspendDebuggee"], false);
    assert_eq!(json["exceptionBreakpointFilters"], json!([]));
    assert_eq!(json["breakpointModes"], json!([]));
    assert_eq!(json.as_object().unwrap().len(), 21, "{json}");
}

/// An error passed up with `?` is an exception, with the error when it is known.
#[test]
fn an_error_passed_up_is_an_exception()
{
    let thread = ThreadId::new(259);
    let body = |event: StopEvent| StoppedEventBody::from_stop(&event, |_| None, None).unwrap();
    let error = |error: Option<&str>| {
        body(StopEvent::ErrorPropagated {
            thread,
            pc: Address::new(0x2000),
            error: error.map(str::to_owned),
        })
    };
    golden(
        &error(Some("Low(5)")),
        r#"{"reason":"exception","threadId":259,"allThreadsStopped":true,"text":"error passed up with ?: Low(5)"}"#,
    );
    assert_eq!(error(None).text.as_deref(), Some("error passed up with ?"));
}

#[test]
fn stopped_bodies_follow_the_design_mapping()
{
    let thread = ThreadId::new(259);
    let names = |signal| (signal == 11).then_some("SIGSEGV");
    let body =
        |event: StopEvent| StoppedEventBody::from_stop(&event, names, Some(Address::new(0x1000))).expect("a stopped body");

    golden(
        &body(StopEvent::Breakpoint {
            thread,
            pc: Address::new(0x1000),
        }),
        r#"{"reason":"breakpoint","threadId":259,"allThreadsStopped":true}"#,
    );
    golden(
        &body(StopEvent::Panic {
            thread,
            pc: Address::new(0x2000),
            message: Some("boom 7".into()),
        }),
        r#"{"reason":"exception","threadId":259,"allThreadsStopped":true,"text":"panic: boom 7"}"#,
    );
    golden(
        &body(StopEvent::Panic {
            thread,
            pc: Address::new(0x2000),
            message: None,
        }),
        r#"{"reason":"exception","threadId":259,"allThreadsStopped":true,"text":"panic"}"#,
    );
    golden(
        &body(StopEvent::Panic {
            thread,
            pc: Address::new(0x2000),
            message: Some(String::new()),
        }),
        r#"{"reason":"exception","threadId":259,"allThreadsStopped":true,"text":"panic"}"#,
    );
    assert_eq!(body(StopEvent::SingleStep { thread }).reason, StoppedReason::Step);
    golden(
        &body(StopEvent::Signal { thread, signal: 11 }),
        r#"{"reason":"exception","threadId":259,"allThreadsStopped":true,"text":"signal 11 (SIGSEGV)"}"#,
    );
    assert_eq!(
        body(StopEvent::Signal { thread, signal: 40 }).text.as_deref(),
        Some("signal 40")
    );
    let fault = |kind, address, stack_overflow| {
        let fault = body(StopEvent::Fault {
            thread,
            kind,
            detail: "native reason".into(),
            address,
            cause: None,
            stack_overflow,
        });
        assert_eq!(fault.reason, StoppedReason::Exception);
        fault.text.expect("a text")
    };
    let address = Some(Address::new(0x8));
    assert_eq!(
        fault(FaultKind::MemoryAccess, address, false),
        "memory access fault: the access to address 0x8 failed"
    );
    assert_eq!(
        fault(FaultKind::MemoryAccess, address, true),
        "stack overflow: the thread used all of its stack and cannot access address 0x8 past its end"
    );
    assert_eq!(
        fault(FaultKind::MemoryAccess, Some(Address::new(0x1000)), false),
        "memory access fault: the program tried to run code at address 0x1000"
    );
    assert_eq!(fault(FaultKind::IllegalInstruction, None, false), "illegal instruction");
    assert_eq!(fault(FaultKind::Other, None, false), "fault: native reason");
    golden(
        &body(StopEvent::Interrupted { thread: None }),
        r#"{"reason":"pause","allThreadsStopped":true}"#,
    );
    golden(
        &body(StopEvent::Exec {
            thread,
            program: Some("/bin/new".into()),
        }),
        r#"{"reason":"exec","threadId":259,"allThreadsStopped":true,"text":"new program /bin/new"}"#,
    );
    let other = body(StopEvent::Other {
        thread: Some(thread),
        reason: "odd".into(),
    });
    assert_eq!((other.reason, other.text.as_deref()), (StoppedReason::Pause, Some("odd")));

    assert_eq!(StoppedEventBody::from_stop(&StopEvent::Exited { code: 0 }, names, None), None);
    assert_eq!(StoppedEventBody::from_stop(&StopEvent::killed(9), names, None), None);
    golden(
        &StoppedEventBody::entry(Some(thread)),
        r#"{"reason":"entry","threadId":259,"allThreadsStopped":true}"#,
    );
}

#[test]
fn continued_exited_and_output_bodies()
{
    golden(
        &ContinuedEventBody {
            thread_id: 259,
            all_threads_continued: true,
        },
        r#"{"threadId":259,"allThreadsContinued":true}"#,
    );
    golden(&ExitedEventBody { exit_code: 3 }, r#"{"exitCode":3}"#);
    golden(
        &OutputEventBody::from(&Output {
            stream: OutputStream::Stderr,
            text: "oops\n".into(),
        }),
        r#"{"category":"stderr","output":"oops\n"}"#,
    );
}

#[test]
fn thread_ids_round_trip_every_u64()
{
    for raw in [0, 259, u64::MAX] {
        assert_eq!(core_thread(thread_id(ThreadId::new(raw))), ThreadId::new(raw));
    }
    golden(
        &ThreadsResponseBody {
            threads: vec![
                Thread::from(ThreadId::new(259)),
                Thread::named(ThreadId::new(260), Some("worker")),
            ],
        },
        r#"{"threads":[{"id":259,"name":"thread 259"},{"id":260,"name":"worker"}]}"#,
    );
}

#[test]
fn disassemble_arguments_and_rows_use_dap_names()
{
    let arguments: DisassembleArguments = serde_json::from_value(json!({
        "memoryReference": "0x0000000100003f00",
        "instructionOffset": -4,
        "instructionCount": 8,
        "resolveSymbols": true,
    }))
    .unwrap();
    assert_eq!(arguments.memory_reference, "0x0000000100003f00");
    assert_eq!((arguments.offset, arguments.instruction_offset), (None, Some(-4)));
    assert_eq!(arguments.instruction_count, 8);

    golden(
        &DisassembleResponseBody {
            instructions: vec![
                DisassembledInstruction {
                    address: "0x0000000100003f00".into(),
                    instruction_bytes: Some("fd 7b bf a9".into()),
                    instruction: "stp x29, x30, [sp, #-0x10]!".into(),
                    symbol: Some("main".into()),
                    location: Some(Source::from_path("/src/main.rs")),
                    line: Some(3),
                    column: None,
                    presentation_hint: None,
                },
                DisassembledInstruction {
                    address: "0x0000000000000000".into(),
                    instruction_bytes: None,
                    instruction: "??".into(),
                    symbol: None,
                    location: None,
                    line: None,
                    column: None,
                    presentation_hint: Some(DisassembledInstructionPresentationHint::Invalid),
                },
            ],
        },
        r#"{"instructions":[{"address":"0x0000000100003f00","instructionBytes":"fd 7b bf a9","instruction":"stp x29, x30, [sp, #-0x10]!","symbol":"main","location":{"name":"main.rs","path":"/src/main.rs"},"line":3},{"address":"0x0000000000000000","instruction":"??","presentationHint":"invalid"}]}"#,
    );
}
