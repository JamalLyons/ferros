//! The core object shapes: `stop`, `error`, `breakpoint`, `frame`, `variable`, `output`.

use super::golden;
use crate::async_task::{AsyncBacktrace, AsyncFrame, AsyncTask, AsyncTaskState, AsyncTasksList, CoroutineState, TaskFuture};
use crate::breakpoint::{Breakpoint, BreakpointLocation, BreakpointSite};
use crate::error::{ErrorCode, ErrorDetail, ErrorObject};
use crate::frame::{Frame, FrameKind, FrameLocation, FrameOrigin, FrameStatus, SymbolLanguage, SymbolSource};
use crate::hex::{HexAddress, HexFrameId};
use crate::payloads::{Output, OutputStream};
use crate::stop::{FaultCause, FaultKind, PropagatedError, SourcePosition, Stop, StopReason};
use crate::variable::{Variable, VariableScope};

#[test]
fn stop_breakpoint()
{
    let stop = Stop {
        thread_id: Some(259),
        pc: Some(HexAddress(0x1_0000_3e20)),
        breakpoint_id: Some(1),
        location: Some(SourcePosition {
            function: Some("demo::compute".into()),
            file: Some("/Users/dev/demo/src/main.rs".into()),
            line: Some(42),
        }),
        source_line: Some("let sum = a + b;".into()),
        ..Stop::new(StopReason::Breakpoint)
    };
    golden(
        &stop,
        r#"{"reason":"breakpoint","terminal":false,"thread_id":259,"pc":"0x100003e20","breakpoint_id":1,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":{"function":"demo::compute","file":"/Users/dev/demo/src/main.rs","line":42},"source_line":"let sum = a + b;"}"#,
    );
}

#[test]
fn stop_signal_fault_exit()
{
    let signal = Stop {
        thread_id: Some(7),
        signal: Some(2),
        suppressed: Some(true),
        ..Stop::new(StopReason::Signal)
    };
    golden(
        &signal,
        r#"{"reason":"signal","terminal":false,"thread_id":7,"pc":null,"breakpoint_id":null,"signal":2,"suppressed":true,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}"#,
    );
    let fault = Stop {
        thread_id: Some(7),
        pc: Some(HexAddress(0x10)),
        fault_kind: Some(FaultKind::MemoryAccess),
        detail: Some("bad access".into()),
        ..Stop::new(StopReason::Fault)
    };
    golden(
        &fault,
        r#"{"reason":"fault","terminal":false,"thread_id":7,"pc":"0x10","breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":"memory_access","exit_code":null,"detail":"bad access","location":null,"source_line":null}"#,
    );
    // Fields added after v1 shipped come last, and only when there is something to say.
    let named = Stop {
        signal: Some(11),
        ..Stop::new(StopReason::Killed)
    }
    .with_signal_name(|signal| (signal == 11).then_some("SIGSEGV"));
    golden(
        &named,
        r#"{"reason":"killed","terminal":true,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":11,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null,"signal_name":"SIGSEGV"}"#,
    );
    let overflow = Stop {
        fault_address: Some(HexAddress(0x4000)),
        fault_cause: Some(FaultCause::NotPermitted),
        stack_overflow: true,
        ..fault
    };
    golden(
        &overflow,
        r#"{"reason":"fault","terminal":false,"thread_id":7,"pc":"0x10","breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":"memory_access","exit_code":null,"detail":"bad access","location":null,"source_line":null,"fault_address":"0x4000","fault_cause":"not_permitted","stack_overflow":true}"#,
    );
    let error = Stop {
        error: Some(Box::new(PropagatedError {
            value: "Low(5)".into(),
            type_name: Some("app::Low".into()),
            unavailable_reason: None,
        })),
        detail: Some("Low(5)".into()),
        ..Stop::new(StopReason::ErrorPropagated)
    };
    golden(
        &error,
        r#"{"reason":"error_propagated","terminal":false,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":"Low(5)","location":null,"source_line":null,"error":{"value":"Low(5)","type_name":"app::Low"}}"#,
    );
    let exited = Stop {
        exit_code: Some(3),
        ..Stop::new(StopReason::Exited)
    };
    golden(
        &exited,
        r#"{"reason":"exited","terminal":true,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":3,"detail":null,"location":null,"source_line":null}"#,
    );
}

#[test]
fn stop_reason_and_fault_kind_names()
{
    let reasons = [
        (StopReason::Breakpoint, "breakpoint"),
        (StopReason::Panic, "panic"),
        (StopReason::SingleStep, "single_step"),
        (StopReason::Watchpoint, "watchpoint"),
        (StopReason::Signal, "signal"),
        (StopReason::Fault, "fault"),
        (StopReason::Interrupted, "interrupted"),
        (StopReason::Exec, "exec"),
        (StopReason::ErrorPropagated, "error_propagated"),
        (StopReason::Exited, "exited"),
        (StopReason::Killed, "killed"),
        (StopReason::Other, "other"),
    ];
    assert_eq!(reasons.clone().map(|(reason, _)| reason), StopReason::ALL);
    for (reason, name) in reasons {
        golden(&reason, &format!("\"{name}\""));
    }
    let kinds = [
        (FaultKind::MemoryAccess, "memory_access"),
        (FaultKind::IllegalInstruction, "illegal_instruction"),
        (FaultKind::Arithmetic, "arithmetic"),
        (FaultKind::Other, "other"),
    ];
    for (kind, name) in kinds {
        golden(&kind, &format!("\"{name}\""));
    }
}

#[test]
fn error_object()
{
    golden(
        &ErrorObject::new(ErrorCode::NotStopped, "Process must be stopped for this operation"),
        r#"{"code":"not_stopped","message":"Process must be stopped for this operation","detail":{"remedy":"The program is running. Send `interrupt`, or wait for a `stopped` event, then retry the command."}}"#,
    );
    let with_detail = ErrorObject::new(ErrorCode::BreakpointNotFound, "No breakpoint with id 99").with_detail(ErrorDetail {
        breakpoint_id: Some(99),
        ..ErrorDetail::default()
    });
    golden(
        &with_detail,
        r#"{"code":"breakpoint_not_found","message":"No breakpoint with id 99","detail":{"breakpoint_id":99,"remedy":"Run `breakpoints` to list the breakpoint ids."}}"#,
    );
    // A code without a remedy and no other detail is `null`; an explicit remedy wins.
    golden(
        &ErrorObject::new(ErrorCode::InvalidArgument, "bad"),
        r#"{"code":"invalid_argument","message":"bad","detail":null}"#,
    );
    let explicit = ErrorObject::new(ErrorCode::NotStopped, "m").with_detail(ErrorDetail {
        remedy: Some("wait".into()),
        ..ErrorDetail::default()
    });
    assert_eq!(explicit.remedy(), Some("wait"));
    let all = ErrorDetail {
        pid: Some(1),
        breakpoint_id: Some(2),
        thread_id: Some(3),
        os_code: Some(-4),
        path: Some("/a".into()),
        remedy: Some("sign it".into()),
        skipped: Some(vec!["backtrace".into(), "locals".into()]),
        reason: Some(StopReason::Exited),
    };
    golden(
        &all,
        r#"{"pid":1,"breakpoint_id":2,"thread_id":3,"os_code":-4,"path":"/a","remedy":"sign it","skipped":["backtrace","locals"],"reason":"exited"}"#,
    );
}

#[test]
fn error_codes_are_stable()
{
    let expected = [
        ("parse_error", -32700),
        ("invalid_request", -32600),
        ("unknown_command", -32601),
        ("invalid_argument", -32602),
        ("unsupported_version", -32602),
        ("not_attached", -32001),
        ("not_stopped", -32002),
        ("already_attached", -32003),
        ("not_running", -32004),
        ("process_not_found", -32005),
        ("not_found", -32022),
        ("thread_not_found", -32006),
        ("no_thread_selected", -32007),
        ("breakpoint_not_found", -32008),
        ("permission_denied", -32009),
        ("source_lookup", -32010),
        ("no_debug_info", -32011),
        ("image_mapping", -32012),
        ("symbol_load", -32013),
        ("resource_exhausted", -32014),
        ("backend_unsupported", -32015),
        ("stop_pending", -32016),
        ("cleanup_failed", -32017),
        ("os_error", -32018),
        ("io_error", -32019),
        ("invalid_state", -32020),
        ("stale_handle", -32021),
        ("internal_error", -32603),
    ];
    assert_eq!(ErrorCode::ALL.len(), expected.len());
    for (code, (name, rpc)) in ErrorCode::ALL.into_iter().zip(expected) {
        assert_eq!(code.as_str(), name);
        assert_eq!(code.json_rpc_code(), rpc, "{name}");
        golden(&code, &format!("\"{name}\""));
    }
}

#[test]
fn breakpoint_object()
{
    let breakpoint = Breakpoint {
        id: 2,
        location: BreakpointLocation::Function {
            function: "demo::compute".into(),
        },
        enabled: true,
        hit_count: 1,
        hit_condition: None,
        condition: None,
        log_message: None,
        collect: false,
        collect_where: None,
        pending: None,
        sites: vec![BreakpointSite {
            address: HexAddress(0x1_0000_3e10),
            function: Some("demo::compute".into()),
            file: Some("/Users/dev/demo/src/main.rs".into()),
            line: Some(40),
            image: None,
        }],
        hardware: false,
    };
    golden(
        &breakpoint,
        r#"{"id":2,"location":{"kind":"function","function":"demo::compute"},"enabled":true,"hit_count":1,"pending":null,"sites":[{"address":"0x100003e10","function":"demo::compute","file":"/Users/dev/demo/src/main.rs","line":40}]}"#,
    );
    golden(
        &BreakpointLocation::Line {
            file: "src/main.rs".into(),
            line: 42,
        },
        r#"{"kind":"line","file":"src/main.rs","line":42}"#,
    );
    golden(
        &BreakpointLocation::Address {
            address: HexAddress(0x1000),
        },
        r#"{"kind":"address","address":"0x1000"}"#,
    );
    let pending = Breakpoint {
        id: 3,
        location: BreakpointLocation::Line {
            file: "lib.rs".into(),
            line: 1,
        },
        enabled: true,
        hit_count: 0,
        hit_condition: None,
        condition: None,
        log_message: None,
        collect: false,
        collect_where: None,
        pending: Some("no process".into()),
        sites: Vec::new(),
        hardware: false,
    };
    golden(
        &pending,
        r#"{"id":3,"location":{"kind":"line","file":"lib.rs","line":1},"enabled":true,"hit_count":0,"pending":"no process","sites":[]}"#,
    );
    golden(&crate::HitCondition::Equal { count: 5 }, r#"{"op":"equal","count":5}"#);
    golden(
        &crate::HitCondition::GreaterOrEqual { count: 3 },
        r#"{"op":"greater_or_equal","count":3}"#,
    );
    golden(&crate::HitCondition::Multiple { count: 4 }, r#"{"op":"multiple","count":4}"#);
}

fn sample_frame() -> Frame
{
    Frame {
        id: HexFrameId(0x7f1a_0000_0000_0001_8a9b_0000_0000_1000),
        index: 0,
        thread_id: 259,
        kind: FrameKind::Physical,
        physical_frame_id: None,
        inline_depth: None,
        pc: HexAddress(0x1_0000_3e20),
        sp: HexAddress(0x1_6fdf_ea00),
        fp: HexAddress(0x1_6fdf_ea40),
        return_address: Some(HexAddress(0x1_0000_3f04)),
        function: Some("demo::compute".into()),
        symbol_source: Some(SymbolSource::DebugInfo),
        language: Some(SymbolLanguage::Rust),
        location: Some(FrameLocation {
            file: "/Users/dev/demo/src/main.rs".into(),
            line: Some(42),
            column: Some(13),
        }),
        status: FrameStatus::Complete,
        origin: FrameOrigin::User,
        selected: true,
    }
}

pub(super) const SAMPLE_FRAME_JSON: &str = r#"{"id":"0x7f1a0000000000018a9b000000001000","index":0,"thread_id":259,"kind":"physical","physical_frame_id":null,"inline_depth":null,"pc":"0x100003e20","sp":"0x16fdfea00","fp":"0x16fdfea40","return_address":"0x100003f04","function":"demo::compute","symbol_source":"debug_info","language":"rust","location":{"file":"/Users/dev/demo/src/main.rs","line":42,"column":13},"status":"complete","origin":"user","selected":true}"#;

pub(super) fn frame() -> Frame
{
    sample_frame()
}

#[test]
fn frame_object()
{
    golden(&sample_frame(), SAMPLE_FRAME_JSON);
    let inlined = Frame {
        index: 1,
        kind: FrameKind::Inlined,
        physical_frame_id: Some(HexFrameId(0xab)),
        inline_depth: Some(0),
        return_address: None,
        function: None,
        symbol_source: Some(SymbolSource::SymbolTable),
        language: Some(SymbolLanguage::Cpp),
        location: None,
        status: FrameStatus::CfiFallback,
        origin: FrameOrigin::Unknown,
        selected: false,
        ..sample_frame()
    };
    golden(
        &inlined,
        r#"{"id":"0x7f1a0000000000018a9b000000001000","index":1,"thread_id":259,"kind":"inlined","physical_frame_id":"0xab","inline_depth":0,"pc":"0x100003e20","sp":"0x16fdfea00","fp":"0x16fdfea40","return_address":null,"function":null,"symbol_source":"symbol_table","language":"c++","location":null,"status":"cfi_fallback","origin":"unknown","selected":false}"#,
    );
    golden(&SymbolLanguage::C, r#""c""#);
    golden(&SymbolLanguage::Unknown, r#""unknown""#);
    golden(&FrameStatus::InstructionAnalysis, r#""instruction_analysis""#);
    golden(&FrameOrigin::Std, r#""std""#);
    golden(&FrameOrigin::Dependency, r#""dependency""#);
}

pub(super) fn variable() -> Variable
{
    Variable {
        name: "items".into(),
        type_name: Some("alloc::vec::Vec<i32, alloc::alloc::Global>".into()),
        value: "vec![10, 20, 30]".into(),
        available: true,
        unavailable_reason: None,
        address: Some(HexAddress(0x1_6fdf_ea18)),
        scope: Some(VariableScope::Local),
        children_handle: Some(4),
        has_children: true,
    }
}

pub(super) const VARIABLE_JSON: &str = r#"{"name":"items","type_name":"alloc::vec::Vec<i32, alloc::alloc::Global>","value":"vec![10, 20, 30]","available":true,"unavailable_reason":null,"address":"0x16fdfea18","scope":"local","children_handle":4,"has_children":true}"#;

#[test]
fn variable_object()
{
    golden(&variable(), VARIABLE_JSON);
    golden(&VariableScope::Argument, r#""argument""#);
    golden(&VariableScope::Static, r#""static""#);
}

#[test]
fn output_object()
{
    golden(
        &Output {
            stream: OutputStream::Stderr,
            text: "warning: retry 1\n".into(),
        },
        r#"{"stream":"stderr","text":"warning: retry 1\n"}"#,
    );
    golden(&OutputStream::Stdout, r#""stdout""#);
}

#[test]
fn hex_rejects_bad_input()
{
    for bad in [
        r#""100""#,
        r#""0x""#,
        r#""0xzz""#,
        "16",
        r#""0x1ffffffffffffffff""#,
        r#""0x+1""#,
    ] {
        assert!(serde_json::from_str::<HexAddress>(bad).is_err(), "{bad} accepted");
    }
    let upper: HexAddress = serde_json::from_str(r#""0xABC""#).unwrap();
    assert_eq!(upper, HexAddress(0xabc));
    let id: HexFrameId = serde_json::from_str(r#""0xffffffffffffffffffffffffffffffff""#).unwrap();
    assert_eq!(id, HexFrameId(u128::MAX));
}

#[test]
fn async_task_and_frame_objects()
{
    for (state, name) in [
        (AsyncTaskState::Running, "running"),
        (AsyncTaskState::Scheduled, "scheduled"),
        (AsyncTaskState::Idle, "idle"),
        (AsyncTaskState::Complete, "complete"),
        (AsyncTaskState::Other, "other"),
    ] {
        golden(&state, &format!(r#""{name}""#));
    }

    let running = AsyncTask {
        id: 1,
        state: AsyncTaskState::Running,
        thread_id: Some(259),
        address: HexAddress(0x6000_0001_0000),
        future: Some(TaskFuture {
            type_name: "app::serve::{async_fn_env#0}".into(),
            function: "app::serve".into(),
            address: HexAddress(0x6000_0001_0040),
        }),
        name: None,
        spawn_location: None,
    };
    golden(
        &running,
        r#"{"id":1,"state":"running","thread_id":259,"address":"0x600000010000","future":{"type_name":"app::serve::{async_fn_env#0}","function":"app::serve","address":"0x600000010040"}}"#,
    );

    let named = AsyncTask {
        id: 2,
        state: AsyncTaskState::Idle,
        thread_id: None,
        address: HexAddress(0x6000_0002_0000),
        future: None,
        name: Some("worker".into()),
        spawn_location: Some(FrameLocation {
            file: "/app/src/main.rs".into(),
            line: Some(12),
            column: Some(5),
        }),
    };
    golden(
        &named,
        r#"{"id":2,"state":"idle","thread_id":null,"address":"0x600000020000","future":null,"name":"worker","spawn_location":{"file":"/app/src/main.rs","line":12,"column":5}}"#,
    );

    golden(
        &AsyncTasksList {
            runtime: Some("tokio".into()),
            tasks: vec![running],
            diagnostic: None,
            stop: None,
        },
        r#"{"runtime":"tokio","tasks":[{"id":1,"state":"running","thread_id":259,"address":"0x600000010000","future":{"type_name":"app::serve::{async_fn_env#0}","function":"app::serve","address":"0x600000010040"}}]}"#,
    );
    golden(
        &AsyncTasksList {
            runtime: None,
            tasks: Vec::new(),
            diagnostic: Some("no supported async runtime is linked into the program (supported: tokio)".into()),
            stop: Some(5),
        },
        r#"{"runtime":null,"tasks":[],"diagnostic":"no supported async runtime is linked into the program (supported: tokio)","stop":5}"#,
    );

    golden(&CoroutineState::Unresumed, r#"{"kind":"unresumed"}"#);
    golden(&CoroutineState::Returned, r#"{"kind":"returned"}"#);
    golden(&CoroutineState::Panicked, r#"{"kind":"panicked"}"#);
    golden(&CoroutineState::Suspended { index: 2 }, r#"{"kind":"suspended","index":2}"#);
    golden(&CoroutineState::Other, r#"{"kind":"other"}"#);
    assert_eq!(CoroutineState::Suspended { index: 2 }.suspend_index(), Some(2));
    assert_eq!(CoroutineState::Unresumed.suspend_index(), None);

    let frame = AsyncFrame {
        index: 0,
        function: "app::leaf".into(),
        coroutine_type: "app::leaf::{async_fn_env#0}".into(),
        state: CoroutineState::Suspended { index: 0 },
        await_location: Some(FrameLocation {
            file: "/app/src/main.rs".into(),
            line: Some(42),
            column: None,
        }),
        address: Some(HexAddress(0x6000_0001_0080)),
        polling: false,
    };
    golden(
        &frame,
        r#"{"index":0,"function":"app::leaf","coroutine_type":"app::leaf::{async_fn_env#0}","state":{"kind":"suspended","index":0},"await_location":{"file":"/app/src/main.rs","line":42,"column":null},"address":"0x600000010080"}"#,
    );
    golden(
        &AsyncBacktrace {
            task_id: 7,
            frames: vec![frame],
        },
        r#"{"task_id":7,"frames":[{"index":0,"function":"app::leaf","coroutine_type":"app::leaf::{async_fn_env#0}","state":{"kind":"suspended","index":0},"await_location":{"file":"/app/src/main.rs","line":42,"column":null},"address":"0x600000010080"}]}"#,
    );
}

/// Issue #1236: a frame a thread is polling says so; `polling` is absent when `false`.
#[test]
fn a_polled_async_frame_carries_polling()
{
    golden(
        &AsyncFrame {
            index: 0,
            function: "app::running".into(),
            coroutine_type: "app::running::{async_fn_env#0}".into(),
            state: CoroutineState::Unresumed,
            await_location: None,
            address: None,
            polling: true,
        },
        r#"{"index":0,"function":"app::running","coroutine_type":"app::running::{async_fn_env#0}","state":{"kind":"unresumed"},"polling":true}"#,
    );
}
