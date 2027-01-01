//! Conversions from `ferros-core` types into protocol objects.

use std::path::PathBuf;

use ferros_controller::{self as controller, ControllerEvent, Released, RenderedValue, StopDetails, ValueOrigin};
use ferros_core::backend::{ImageRole as CoreImageRole, LoadedImage};
use ferros_core::{
    Address, Architecture, BackendError, BreakpointHit, BuildId, BuildIdentity, DebuggerError, FaultKind as CoreFaultKind,
    FrameId, FrameKind as CoreFrameKind, FrameStatus as CoreFrameStatus, LogicalBreakpoint, LogicalBreakpointId, Registers,
    SessionState, SourceLocation, SourcePosition as CoreSourcePosition, StackFrame, StopEvent,
    SymbolLanguage as CoreLanguage, SymbolName, ThreadId,
};

use super::golden;
use crate::agent::AgentViewOptions;
use crate::breakpoint::{Breakpoint, BreakpointLocation};
use crate::envelope::EventData;
use crate::error::{ErrorCode, ErrorDetail, ErrorObject};
use crate::frame::{Frame, FrameKind, SymbolLanguage, SymbolSource};
use crate::hex::{HexAddress, HexFrameId};
use crate::payloads::{
    BuildIdInfo, Continued, ExitReason, Exited, Image, ImageRole, Locals, Memory, Output, OutputDropped, OutputStream,
    Ownership, Print, Quit, QuitAction, RegisterSet, Started, State, StaticEntry, Status, ThreadsList,
};
use crate::stop::{FaultKind, SourcePosition, Stop, StopReason};
use crate::variable::{Variable, VariableScope};

const THREAD: ThreadId = ThreadId::new(259);

fn position() -> CoreSourcePosition
{
    CoreSourcePosition {
        function: Some("demo::compute".into()),
        file: Some("/src/main.rs".into()),
        line: Some(42),
    }
}

/// `detail` names the new program of an `exec`, and says why a process was killed.
#[test]
fn an_exec_and_an_explained_kill_carry_a_detail()
{
    let exec = Stop::from(StopEvent::Exec {
        thread: THREAD,
        program: Some("/bin/new".into()),
    });
    assert_eq!((exec.detail.as_deref(), exec.terminal), (Some("/bin/new"), false));
    let explained = StopEvent::Killed {
        signal: 5,
        detail: Some("why".into()),
    };
    assert_eq!(Stop::from(&explained).detail.as_deref(), Some("why"));
    assert_eq!(Exited::from_stop(&explained).unwrap().detail.as_deref(), Some("why"));
}

#[test]
fn stop_from_a_fault()
{
    let fault = Stop::from(StopEvent::Fault {
        thread: THREAD,
        kind: CoreFaultKind::Arithmetic,
        detail: "div".into(),
        address: None,
        cause: None,
        stack_overflow: false,
    });
    assert_eq!(
        (fault.fault_kind, fault.detail.as_deref()),
        (Some(FaultKind::Arithmetic), Some("div"))
    );

    // An overflow keeps the kind an older client knows.
    let overflow = Stop::from(StopEvent::Fault {
        thread: THREAD,
        kind: CoreFaultKind::MemoryAccess,
        detail: "guard".into(),
        address: Some(Address::new(0x4000)),
        cause: None,
        stack_overflow: true,
    });
    assert_eq!(
        (overflow.fault_kind, overflow.fault_address, overflow.stack_overflow),
        (Some(FaultKind::MemoryAccess), Some(HexAddress(0x4000)), true)
    );
}

#[test]
fn stop_from_every_stop_event()
{
    let cases = [
        (
            StopEvent::Breakpoint {
                thread: THREAD,
                pc: Address::new(0x1000),
            },
            StopReason::Breakpoint,
        ),
        (
            StopEvent::Panic {
                thread: THREAD,
                pc: Address::new(0x2000),
                message: Some("boom 7".into()),
            },
            StopReason::Panic,
        ),
        (StopEvent::SingleStep { thread: THREAD }, StopReason::SingleStep),
        (
            StopEvent::Signal {
                thread: THREAD,
                signal: 2,
            },
            StopReason::Signal,
        ),
        (
            StopEvent::Fault {
                thread: THREAD,
                kind: CoreFaultKind::IllegalInstruction,
                detail: "udf".into(),
                address: None,
                cause: None,
                stack_overflow: false,
            },
            StopReason::Fault,
        ),
        (StopEvent::Interrupted { thread: None }, StopReason::Interrupted),
        (
            StopEvent::Exec {
                thread: THREAD,
                program: Some("/bin/new".into()),
            },
            StopReason::Exec,
        ),
        (StopEvent::Exited { code: 3 }, StopReason::Exited),
        (StopEvent::killed(9), StopReason::Killed),
        (
            StopEvent::Other {
                thread: Some(THREAD),
                reason: "odd".into(),
            },
            StopReason::Other,
        ),
    ];
    for (event, reason) in cases {
        let stop = Stop::from(&event);
        assert_eq!(stop.reason, reason);
        assert_eq!(stop.terminal, event.is_terminal());
        assert_eq!(stop.thread_id, event.thread().map(ThreadId::raw));
    }

    let breakpoint = Stop::from(StopEvent::Breakpoint {
        thread: THREAD,
        pc: Address::new(0x1000),
    });
    assert_eq!(breakpoint.pc, Some(HexAddress(0x1000)));
    let panic = Stop::from(StopEvent::Panic {
        thread: THREAD,
        pc: Address::new(0x2000),
        message: Some("boom 7".into()),
    });
    assert_eq!(
        (panic.reason, panic.pc, panic.detail.as_deref()),
        (StopReason::Panic, Some(HexAddress(0x2000)), Some("boom 7"))
    );
    let empty = Stop::from(StopEvent::Panic {
        thread: THREAD,
        pc: Address::new(0x2000),
        message: Some(String::new()),
    });
    assert_eq!(empty.detail, None, "an empty panic message is no detail");
    let signal = Stop::from(StopEvent::Signal {
        thread: THREAD,
        signal: 2,
    });
    assert_eq!(signal.signal, Some(2));
    assert_eq!(Stop::from(StopEvent::Exited { code: 3 }).exit_code, Some(3));
    assert_eq!(Stop::from(StopEvent::killed(9)).signal, Some(9));
    let other = Stop::from(StopEvent::Other {
        thread: None,
        reason: "odd".into(),
    });
    assert_eq!(other.detail.as_deref(), Some("odd"));
}

/// The error is in `error`, and as text in `detail`, where the agent view has it.
#[test]
fn stop_from_an_error_passed_up()
{
    let stop = |error: Option<&str>| {
        Stop::from(StopEvent::ErrorPropagated {
            thread: THREAD,
            pc: Address::new(0x2000),
            error: error.map(str::to_owned),
        })
    };
    golden(
        &stop(Some("Low(5)")),
        r#"{"reason":"error_propagated","terminal":false,"thread_id":259,"pc":"0x2000","breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":"Low(5)","location":null,"source_line":null,"error":{"value":"Low(5)"}}"#,
    );
    golden(
        &stop(Some("Low(5)")).into_agent_view(&AgentViewOptions::default()).agent,
        r#"{"reason":"error_propagated","detail":"Low(5)"}"#,
    );
    let unread = stop(None);
    assert_eq!(unread.detail.as_deref(), Some("<unavailable: the error could not be read>"));
    let error = unread.error.unwrap();
    assert_eq!(Some(error.value), unread.detail);
    assert_eq!(error.unavailable_reason.as_deref(), Some("the error could not be read"));
}

#[test]
fn stop_with_details_and_policy()
{
    let event = StopEvent::Breakpoint {
        thread: THREAD,
        pc: Address::new(0x1_0000_3e20),
    };
    let details = StopDetails {
        breakpoint: Some(BreakpointHit {
            id: LogicalBreakpointId::new(1),
            thread: THREAD,
            site: ferros_core::BreakpointSite {
                address: Address::new(0x1_0000_3e20),
                position: position(),
                image: None,
            },
            condition_error: None,
        }),
        pc: None,
        position: position(),
        watchpoint: None,
        error: None,
        stop_generation: None,
        notices: Vec::new(),
    };
    let stop = Stop::from(&event)
        .with_details(&details)
        .with_source_line(Some("let sum = a + b;   "))
        .with_suppressed(true);
    golden(
        &stop,
        r#"{"reason":"breakpoint","terminal":false,"thread_id":259,"pc":"0x100003e20","breakpoint_id":1,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":{"function":"demo::compute","file":"/src/main.rs","line":42},"source_line":"let sum = a + b;"}"#,
    );

    // Issue #594: a breakpoint whose condition could not be evaluated says why in `detail`.
    let mut unevaluable = details;
    if let Some(hit) = &mut unevaluable.breakpoint {
        hit.condition_error = Some("could not evaluate condition `i == 7`: `i`: optimized out".into());
    }
    assert_eq!(
        Stop::from(&event).with_details(&unevaluable).detail.as_deref(),
        Some("could not evaluate condition `i == 7`: `i`: optimized out")
    );

    // A step takes its pc from the details; empty details add no location.
    let single_step = Stop::from(StopEvent::SingleStep { thread: THREAD }).with_details(&StopDetails {
        pc: Some(Address::new(0x20)),
        stop_generation: Some(4),
        ..StopDetails::default()
    });
    assert_eq!(
        (single_step.pc, single_step.location, single_step.stop),
        (Some(HexAddress(0x20)), None, Some(4))
    );

    let signal = Stop::from(StopEvent::Signal {
        thread: THREAD,
        signal: 2,
    })
    .with_suppressed(false);
    assert_eq!(signal.suppressed, Some(false));
    assert_eq!(SourcePosition::from(position()).line, Some(42));
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row per `DebuggerError` variant")]
fn error_from_debugger_error()
{
    let cases: Vec<(DebuggerError, ErrorCode, ErrorDetail)> = vec![
        (
            DebuggerError::PermissionDenied("no".into()),
            ErrorCode::PermissionDenied,
            ErrorDetail::default(),
        ),
        (
            DebuggerError::InvalidArgument("x".into()),
            ErrorCode::InvalidArgument,
            ErrorDetail::default(),
        ),
        (
            DebuggerError::NoDebugInfo {
                path: PathBuf::from("/bin/a"),
                detail: "none".into(),
            },
            ErrorCode::NoDebugInfo,
            ErrorDetail {
                path: Some("/bin/a".into()),
                ..ErrorDetail::default()
            },
        ),
        (
            DebuggerError::ImageMapping {
                path: PathBuf::from("/bin/b"),
                detail: "x".into(),
            },
            ErrorCode::ImageMapping,
            ErrorDetail {
                path: Some("/bin/b".into()),
                ..ErrorDetail::default()
            },
        ),
        (
            DebuggerError::SymbolLoad {
                path: PathBuf::from("/bin/c"),
                source: Box::new(DebuggerError::NotAttached),
            },
            ErrorCode::SymbolLoad,
            ErrorDetail {
                path: Some("/bin/c".into()),
                ..ErrorDetail::default()
            },
        ),
        (DebuggerError::NotAttached, ErrorCode::NotAttached, ErrorDetail::default()),
        (DebuggerError::NotStopped, ErrorCode::NotStopped, ErrorDetail::default()),
        (
            DebuggerError::BreakpointIdNotFound(99),
            ErrorCode::BreakpointNotFound,
            ErrorDetail {
                breakpoint_id: Some(99),
                ..ErrorDetail::default()
            },
        ),
        (
            DebuggerError::ResourceExhausted("hw".into()),
            ErrorCode::ResourceExhausted,
            ErrorDetail::default(),
        ),
        (
            DebuggerError::Backend(BackendError::Os {
                code: 5,
                message: "eio".into(),
            }),
            ErrorCode::OsError,
            ErrorDetail {
                os_code: Some(5),
                ..ErrorDetail::default()
            },
        ),
        (
            DebuggerError::Io(std::io::Error::other("io")),
            ErrorCode::IoError,
            ErrorDetail::default(),
        ),
        (
            DebuggerError::AlreadyAttached,
            ErrorCode::AlreadyAttached,
            ErrorDetail::default(),
        ),
        (DebuggerError::NotRunning, ErrorCode::NotRunning, ErrorDetail::default()),
        (
            DebuggerError::ThreadNotFound(7),
            ErrorCode::ThreadNotFound,
            ErrorDetail {
                thread_id: Some(7),
                ..ErrorDetail::default()
            },
        ),
        (
            DebuggerError::NoThreadSelected,
            ErrorCode::NoThreadSelected,
            ErrorDetail::default(),
        ),
        (DebuggerError::StaleHandle, ErrorCode::StaleHandle, ErrorDetail::default()),
        (
            DebuggerError::FrameNotFound { index: 3, count: 2 },
            ErrorCode::InvalidArgument,
            ErrorDetail::default(),
        ),
        (
            DebuggerError::ControllerStopped,
            ErrorCode::InternalError,
            ErrorDetail::default(),
        ),
        (DebuggerError::EditDuringStep, ErrorCode::NotStopped, ErrorDetail::default()),
        (
            DebuggerError::SourceLookup(ferros_core::symbols::SourceLookupError::InvalidLine { line: 0 }),
            ErrorCode::SourceLookup,
            ErrorDetail::default(),
        ),
        (
            DebuggerError::Backend(BackendError::StopPending),
            ErrorCode::StopPending,
            ErrorDetail::default(),
        ),
    ];
    for (error, code, detail) in cases {
        let object = ErrorObject::from(&error);
        assert_eq!(object.code, code, "{error:?}");
        assert_eq!(object.message, error.to_string());
        // The code's remedy joins the error's own detail.
        let detail = ErrorDetail {
            remedy: code.remedy().map(str::to_owned),
            ..detail
        };
        assert_eq!(object.detail.as_deref().cloned().unwrap_or_default(), detail, "{error:?}");
    }
}

/// Issue #1058: the errors an agent hits first say what to do next.
#[test]
fn first_hit_errors_carry_a_remedy()
{
    let permission = ErrorObject::from(DebuggerError::PermissionDenied("no".into()));
    let remedy = permission.remedy().expect("permission_denied remedy");
    assert!(remedy.contains("ferros report --target <program>"), "{remedy}");
    assert!(remedy.contains("Do not use sudo"), "{remedy}");
    assert_eq!(
        ErrorObject::from(BackendError::PermissionDenied("p".into())).remedy(),
        Some(remedy)
    );

    let no_debug_info = ErrorObject::from(DebuggerError::NoDebugInfo {
        path: PathBuf::from("/bin/a"),
        detail: "none".into(),
    });
    let remedy = no_debug_info.remedy().expect("no_debug_info remedy");
    assert!(remedy.contains("debug = true"), "{remedy}");
    assert_eq!(no_debug_info.detail.as_ref().and_then(|d| d.path.as_deref()), Some("/bin/a"));

    for error in [DebuggerError::NotStopped, DebuggerError::EditDuringStep] {
        let object = ErrorObject::from(&error);
        let remedy = object.remedy().expect("not_stopped remedy");
        assert!(remedy.contains("interrupt"), "{error:?}: {remedy}");
    }

    // Issue #1136: an x86_64 program says how to check its architecture and rebuild it.
    let unsupported = ErrorObject::from(BackendError::Unsupported("x86-64 target".into()));
    let remedy = unsupported.remedy().expect("backend_unsupported remedy");
    assert!(remedy.contains("file <program>"), "{remedy}");
    assert!(remedy.contains("aarch64-apple-darwin"), "{remedy}");
    assert!(remedy.contains("ferros report --target <program>"), "{remedy}");

    // No remedy for codes whose message is the best guidance; the detail stays `null`.
    assert_eq!(ErrorObject::from(DebuggerError::InvalidArgument("x".into())).detail, None);
}

#[test]
fn error_from_backend_error()
{
    let cases = [
        (BackendError::NotFound("t".into()), ErrorCode::NotFound),
        (BackendError::PermissionDenied("p".into()), ErrorCode::PermissionDenied),
        (BackendError::InvalidState("s".into()), ErrorCode::InvalidState),
        (BackendError::StopPending, ErrorCode::StopPending),
        (BackendError::Unsupported("u".into()), ErrorCode::BackendUnsupported),
        (BackendError::DetachCleanup("d".into()), ErrorCode::CleanupFailed),
        (BackendError::KillCleanup("k".into()), ErrorCode::CleanupFailed),
        (
            BackendError::Os {
                code: -3,
                message: "m".into(),
            },
            ErrorCode::OsError,
        ),
    ];
    for (error, code) in cases {
        let message = error.to_string();
        let wrapped = ErrorObject::from(DebuggerError::Backend(error.clone()));
        let direct = ErrorObject::from(error);
        assert_eq!(direct.code, code);
        assert_eq!(direct.message, message);
        assert_eq!(wrapped, direct);
    }
    let os = ErrorObject::from(BackendError::Os {
        code: -3,
        message: "m".into(),
    });
    assert_eq!(os.detail.unwrap().os_code, Some(-3));
}

#[test]
fn breakpoint_from_logical_breakpoint()
{
    let logical = LogicalBreakpoint {
        id: LogicalBreakpointId::new(2),
        location: ferros_core::BreakpointLocation::Function("demo::compute".into()),
        enabled: true,
        hit_count: 1,
        hit_condition: None,
        condition: None,
        log_message: None,
        log_collect: None,
        sites: vec![ferros_core::BreakpointSite {
            address: Address::new(0x1_0000_3e10),
            position: position(),
            image: None,
        }],
        pending: None,
        hardware: false,
    };
    golden(
        &Breakpoint::from(&logical),
        r#"{"id":2,"location":{"kind":"function","function":"demo::compute"},"enabled":true,"hit_count":1,"pending":null,"sites":[{"address":"0x100003e10","function":"demo::compute","file":"/src/main.rs","line":42}]}"#,
    );
    // Issue #598: a site in a library names it; one in the main executable (above) has no
    // `image` key, so v1 output is unchanged.
    let mut in_library = logical.clone();
    in_library.sites[0].image = Some("/app/libshared.so".into());
    golden(
        &Breakpoint::from(&in_library),
        r#"{"id":2,"location":{"kind":"function","function":"demo::compute"},"enabled":true,"hit_count":1,"pending":null,"sites":[{"address":"0x100003e10","function":"demo::compute","file":"/src/main.rs","line":42,"image":"/app/libshared.so"}]}"#,
    );
    // Issue #594: a value condition and a log message serialize as written.
    let mut logpoint = logical.clone();
    logpoint.condition = Some(ferros_core::values::ValueCondition::parse("i==7").unwrap());
    logpoint.log_message = Some(ferros_core::values::LogMessage::parse("i={i}").unwrap());
    golden(
        &Breakpoint::from(&logpoint),
        r#"{"id":2,"location":{"kind":"function","function":"demo::compute"},"enabled":true,"hit_count":1,"condition":"i == 7","log_message":"i={i}","pending":null,"sites":[{"address":"0x100003e10","function":"demo::compute","file":"/src/main.rs","line":42}]}"#,
    );
    // Issue #593: hit_condition is omitted when None and serialized when Some.
    let mut conditional = logical;
    conditional.hit_condition = Some(ferros_core::HitCondition::Equal(5));
    golden(
        &Breakpoint::from(&conditional),
        r#"{"id":2,"location":{"kind":"function","function":"demo::compute"},"enabled":true,"hit_count":1,"hit_condition":{"op":"equal","count":5},"pending":null,"sites":[{"address":"0x100003e10","function":"demo::compute","file":"/src/main.rs","line":42}]}"#,
    );
    for condition in [
        ferros_core::HitCondition::Equal(5),
        ferros_core::HitCondition::GreaterOrEqual(3),
        ferros_core::HitCondition::Multiple(4),
    ] {
        let proto = crate::HitCondition::from(condition);
        assert_eq!(ferros_core::HitCondition::try_from(&proto).unwrap(), condition);
    }
    for location in [
        ferros_core::BreakpointLocation::Line {
            file: "a.rs".into(),
            line: 3,
        },
        ferros_core::BreakpointLocation::Function("f".into()),
        ferros_core::BreakpointLocation::Address(Address::new(0x40)),
    ] {
        let wire = BreakpointLocation::from(&location);
        assert_eq!(ferros_core::BreakpointLocation::try_from(&wire).unwrap(), location);
    }
}

#[test]
fn frame_from_stack_frame()
{
    let physical_id = FrameId::from_parts(THREAD, 0, 0, Address::new(0x1000), Address::new(0x2000));
    let frame = StackFrame {
        id: FrameId::from_parts(THREAD, 0, 1, Address::new(0x1000), Address::new(0x2000)),
        thread: THREAD,
        index: 0,
        kind: CoreFrameKind::Inlined {
            physical: physical_id,
            depth: 1,
        },
        pc: Address::new(0x1000),
        sp: Address::new(0x2000),
        fp: Address::new(0x2010),
        return_address: None,
        symbol: Some(SymbolName::from_debug_info(
            "_ZN4demo7compute".into(),
            Some("demo::compute".into()),
            CoreLanguage::Rust,
        )),
        location: Some(SourceLocation {
            file: "/src/main.rs".into(),
            line: Some(42),
            column: None,
        }),
        parameters: Vec::new(),
        status: CoreFrameStatus::InstructionAnalysis,
    };
    let wire = Frame::new(&frame, true);
    assert_eq!(wire.id, HexFrameId(frame.id.raw()));
    assert_eq!(wire.kind, FrameKind::Inlined);
    assert_eq!(wire.physical_frame_id, Some(HexFrameId(physical_id.raw())));
    assert_eq!(wire.inline_depth, Some(1));
    assert_eq!(wire.function.as_deref(), Some("demo::compute"));
    assert_eq!(wire.symbol_source, Some(SymbolSource::DebugInfo));
    assert_eq!(wire.language, Some(SymbolLanguage::Rust));
    assert_eq!(wire.location.as_ref().map(|location| location.line), Some(Some(42)));
    assert!(wire.selected);
    let json = serde_json::to_value(&wire).unwrap();
    assert_eq!(json["status"], "instruction_analysis");
    assert_eq!(json["id"], format!("{:#x}", frame.id.raw()));

    let bare = StackFrame {
        kind: CoreFrameKind::Physical,
        symbol: None,
        location: None,
        ..frame
    };
    let wire = Frame::new(&bare, false);
    assert_eq!((wire.physical_frame_id, wire.inline_depth, wire.function), (None, None, None));
    assert_eq!((wire.symbol_source, wire.language), (None, None));
}

#[test]
#[allow(clippy::too_many_lines, reason = "one golden per rendered-value and node shape")]
fn variables_from_rendered_values()
{
    let local = RenderedValue {
        name: "n".into(),
        type_name: Some("i32".into()),
        text: "7".into(),
        unavailable: None,
        origin: ValueOrigin::Local { address: None },
        children: None,
    };
    golden(
        &Variable::from(&local),
        r#"{"name":"n","type_name":"i32","value":"7","available":true,"unavailable_reason":null,"address":null,"scope":"local","children_handle":null,"has_children":false}"#,
    );
    golden(
        &Variable::from(&local).with_children_handle(Some(4)),
        r#"{"name":"n","type_name":"i32","value":"7","available":true,"unavailable_reason":null,"address":null,"scope":"local","children_handle":4,"has_children":true}"#,
    );
    let in_memory = RenderedValue {
        origin: ValueOrigin::Local {
            address: Some(Address::new(0x16f_dff0)),
        },
        ..local.clone()
    };
    golden(
        &Variable::from(&in_memory),
        r#"{"name":"n","type_name":"i32","value":"7","available":true,"unavailable_reason":null,"address":"0x16fdff0","scope":"local","children_handle":null,"has_children":false}"#,
    );
    let argument = RenderedValue {
        name: "count".into(),
        origin: ValueOrigin::Argument {
            address: Some(Address::new(0x16f_dfe8)),
        },
        ..local.clone()
    };
    golden(
        &Variable::from(&argument),
        r#"{"name":"count","type_name":"i32","value":"7","available":true,"unavailable_reason":null,"address":"0x16fdfe8","scope":"argument","children_handle":null,"has_children":false}"#,
    );
    let missing = RenderedValue {
        text: "<unavailable: optimized out>".into(),
        unavailable: Some("optimized out".into()),
        ..local.clone()
    };
    let variable = Variable::from(&missing);
    assert!(!variable.available);
    assert_eq!(variable.unavailable_reason.as_deref(), Some("optimized out"));
    assert_eq!(variable.value, "<unavailable: optimized out>");
    // Availability comes from the controller, not from the text: a readable value whose
    // text looks like the marker (a string, say) stays available.
    let lookalike = RenderedValue {
        text: "<unavailable: optimized out>".into(),
        ..local.clone()
    };
    let variable = Variable::from(&lookalike);
    assert!(variable.available);
    assert_eq!(variable.unavailable_reason, None);

    let stat = RenderedValue {
        name: "demo::COUNT".into(),
        type_name: Some("u64".into()),
        text: "3".into(),
        unavailable: None,
        origin: ValueOrigin::Static {
            address: Some(Address::new(0x1_0000_8000)),
            file_address: 0x8000,
            name: "demo::COUNT".into(),
        },
        children: None,
    };
    let print = Print::new("COUNT", &stat);
    assert!(print.is_static);
    assert_eq!(print.static_name.as_deref(), Some("demo::COUNT"));
    assert_eq!(print.variable.scope, Some(VariableScope::Static));
    assert!(!Print::new("n", &local).is_static);
    let entry = StaticEntry::new(0x8000, &stat);
    assert_eq!(
        (entry.file_address, entry.address),
        (HexAddress(0x8000), Some(HexAddress(0x1_0000_8000)))
    );
    assert_eq!(Locals::new(2, &[local]).variables.len(), 1);

    let projected = RenderedValue {
        name: r#"m["k"]"#.into(),
        type_name: Some("u32".into()),
        text: "42".into(),
        unavailable: None,
        origin: ValueOrigin::Projected {
            address: Some(Address::new(0x6000_0100)),
            static_name: None,
        },
        children: None,
    };
    golden(
        &Variable::from(&projected),
        r#"{"name":"m[\"k\"]","type_name":"u32","value":"42","available":true,"unavailable_reason":null,"address":"0x60000100","scope":null,"children_handle":null,"has_children":false}"#,
    );
    let projected_static = RenderedValue {
        name: "TABLE[2]".into(),
        origin: ValueOrigin::Projected {
            address: Some(Address::new(0x1_0000_8008)),
            static_name: Some("demo::TABLE".into()),
        },
        ..projected
    };
    let print_projected_static = Print::new("TABLE[2]", &projected_static);
    assert!(print_projected_static.is_static);
    assert_eq!(print_projected_static.static_name.as_deref(), Some("demo::TABLE"));
    assert_eq!(print_projected_static.variable.scope, None);
    assert_eq!(print_projected_static.variable.address, Some(HexAddress(0x1_0000_8008)));

    let child_node = ferros_controller::ValueNode {
        name: "[0]".into(),
        type_name: Some("u32".into()),
        summary: "10".into(),
        unavailable: None,
        address: None,
        data_address: None,
        children: None,
    };
    golden(
        &Variable::from_node(&child_node, None),
        r#"{"name":"[0]","type_name":"u32","value":"10","available":true,"unavailable_reason":null,"address":null,"scope":null,"children_handle":null,"has_children":false}"#,
    );
    golden(
        &Variable::from_node(&child_node, Some(9)),
        r#"{"name":"[0]","type_name":"u32","value":"10","available":true,"unavailable_reason":null,"address":null,"scope":null,"children_handle":9,"has_children":true}"#,
    );
    let addressed_node = ferros_controller::ValueNode {
        address: Some(Address::new(0x6000_0200)),
        ..child_node.clone()
    };
    golden(
        &Variable::from_node(&addressed_node, None),
        r#"{"name":"[0]","type_name":"u32","value":"10","available":true,"unavailable_reason":null,"address":"0x60000200","scope":null,"children_handle":null,"has_children":false}"#,
    );
    // A node that could not be read carries its reason; the summary is the marker text.
    let missing_node = ferros_controller::ValueNode {
        summary: "<unavailable: optimized out>".into(),
        unavailable: Some("optimized out".into()),
        ..child_node
    };
    golden(
        &Variable::from_node(&missing_node, None),
        r#"{"name":"[0]","type_name":"u32","value":"<unavailable: optimized out>","available":false,"unavailable_reason":"optimized out","address":null,"scope":null,"children_handle":null,"has_children":false}"#,
    );
}

#[test]
fn payloads_from_core()
{
    let mut registers = Registers::new().with_arch(Architecture::Arm64);
    registers.general = (0..31).collect();
    registers.pc = Address::new(0x1000);
    registers.status = 0x6000_0000;
    let set = RegisterSet::new(THREAD, &registers);
    assert_eq!(set.architecture, "arm64");
    assert_eq!(set.status_name, "cpsr");
    assert_eq!(set.lr, Some(HexAddress(30)));
    assert_eq!(set.general.len(), 29);
    assert_eq!(set.general[28].name, "x28");

    let mut other = Registers::new().with_arch(Architecture::X86_64);
    other.general = vec![1, 2];
    let set = RegisterSet::new(THREAD, &other);
    assert_eq!((set.status_name.as_str(), set.lr), ("flags", None));
    assert_eq!(set.general[1].name, "r1");

    golden(
        &Memory::new(Address::new(0x10), &[0, 0xab, 0x7]),
        r#"{"address":"0x10","length":3,"hex":"00ab07"}"#,
    );

    let threads = ThreadsList::new(&[ThreadId::new(5), ThreadId::new(6)], Some(ThreadId::new(6)));
    assert_eq!(threads.selected_thread, Some(6));
    assert!(!threads.threads[0].selected && threads.threads[1].selected);
    assert_eq!(threads.threads[1].index, 1);
    assert_eq!(threads.threads[1].name, None);
    let named = ThreadsList::named(&[(ThreadId::new(5), Some("main".into())), (ThreadId::new(6), None)], None);
    assert_eq!(named.threads[0].name.as_deref(), Some("main"));
    assert_eq!(named.threads[1].name, None);

    let image = LoadedImage {
        path: PathBuf::from("/bin/demo"),
        load_address: Address::new(0x1_0000_0000),
        build_id: BuildIdentity::Known(BuildId::from([0x11; 16])),
        role: CoreImageRole::MainExecutable,
    };
    let wire = Image::from(&image);
    assert_eq!(wire.role, ImageRole::MainExecutable);
    assert_eq!(wire.build_id, BuildIdInfo::Known { value: "11".repeat(16) });
    assert_eq!(BuildIdInfo::from(BuildIdentity::Absent), BuildIdInfo::Absent);

    assert_eq!(
        Quit::from(Some(Released::Detached(ferros_core::ProcessId::new(4)))),
        Quit {
            action: QuitAction::Detached,
            pid: Some(4),
        }
    );
    assert_eq!(Quit::from(None).action, QuitAction::None);

    let pending = LogicalBreakpoint {
        id: LogicalBreakpointId::new(1),
        location: ferros_core::BreakpointLocation::Function("f".into()),
        enabled: true,
        hit_count: 0,
        hit_condition: None,
        condition: None,
        log_message: None,
        log_collect: None,
        sites: Vec::new(),
        pending: Some("no process".into()),
        hardware: false,
    };
    let started = Started::new(ferros_core::ProcessId::new(10), &[pending]);
    assert_eq!((started.pid, started.pending_breakpoints.len()), (10, 1));

    let mut status = controller::Status::new(SessionState::Stopped)
        .pid(Some(ferros_core::ProcessId::new(10)))
        .ownership(Some(ferros_core::ProcessOwnership::Attached))
        .at_entry(true)
        .last_stop(Some(StopEvent::Interrupted { thread: Some(THREAD) }))
        .selected_thread(Some(THREAD))
        .stop_generation(1);
    let wire = Status::from(&status);
    assert_eq!(wire.state, State::Stopped);
    assert_eq!((wire.pid, wire.selected_thread, wire.at_entry), (Some(10), Some(259), true));
    assert_eq!(wire.ownership, Some(Ownership::Attached));
    assert_eq!(wire.last_stop.map(|stop| stop.reason), Some(StopReason::Interrupted));
    // A resume whose stop is not published yet reads as running.
    status.running = true;
    assert_eq!(Status::from(&status).state, State::Running);

    assert_eq!(Exited::from_stop(&StopEvent::killed(9)).unwrap().reason, ExitReason::Killed);
    assert_eq!(Exited::from_stop(&StopEvent::SingleStep { thread: THREAD }), None);
}

#[test]
fn events_from_controller_events()
{
    assert_eq!(
        EventData::from_controller(&ControllerEvent::Continued { thread: None }),
        Some(EventData::Continued(Continued::all()))
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::Continued { thread: Some(THREAD) }),
        Some(EventData::Continued(Continued::thread(THREAD)))
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::Stopped(StopEvent::SingleStep { thread: THREAD })),
        Some(EventData::Stopped(Stop::from(StopEvent::SingleStep { thread: THREAD })))
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
        Some(EventData::Exited(Exited {
            signal_name: None,
            reason: ExitReason::Exited,
            exit_code: Some(0),
            signal: None,
            detail: None,
        }))
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::Output(controller::Output {
            stream: controller::OutputStream::Stderr,
            text: "x".into(),
        })),
        Some(EventData::Output(Output {
            stream: OutputStream::Stderr,
            text: "x".into(),
        }))
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::OutputDropped { bytes: 42 }),
        Some(EventData::OutputDropped(OutputDropped { bytes: 42 }))
    );
    let log = EventData::from_controller(&ControllerEvent::Log(ferros_core::LogpointMessage {
        id: LogicalBreakpointId::new(3),
        thread: THREAD,
        text: "i=7".into(),
        dropped_before: 0,
    }))
    .expect("a log event");
    golden(
        &crate::Event::new(log),
        r#"{"version":1,"kind":"event","event":"log","data":{"breakpoint_id":3,"thread_id":259,"text":"i=7","dropped_before":0}}"#,
    );
    let resolved = LogicalBreakpoint {
        id: LogicalBreakpointId::new(4),
        location: ferros_core::BreakpointLocation::Function("dlopen_lib::loaded_fn".into()),
        enabled: true,
        hit_count: 0,
        hit_condition: None,
        condition: None,
        log_message: None,
        log_collect: None,
        sites: Vec::new(),
        pending: None,
        hardware: false,
    };
    assert_eq!(
        EventData::from_controller(&ControllerEvent::BreakpointChanged(Box::new(resolved.clone()))),
        Some(EventData::Breakpoint(crate::payloads::BreakpointEvent {
            reason: crate::payloads::BreakpointEventReason::Changed,
            breakpoint: crate::breakpoint::Breakpoint::from(&resolved),
        }))
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::WaitFailed(DebuggerError::NotAttached)),
        None
    );
    assert_eq!(
        EventData::from_controller(&ControllerEvent::WaitStopped(DebuggerError::NotAttached)),
        None
    );
}

#[test]
fn log_report_event_from_controller()
{
    let report = EventData::from_controller(&ControllerEvent::LogReport(ferros_core::LogpointReport {
        id: LogicalBreakpointId::new(3),
        hits: 5000,
        series: vec![
            ferros_core::LogSeries {
                path: "i".into(),
                first: "1".into(),
                last: "5000".into(),
                distinct: 32,
                distinct_capped: true,
                runs: Vec::new(),
            },
            ferros_core::LogSeries {
                path: "it.qty".into(),
                first: "10".into(),
                last: "10".into(),
                distinct: 2,
                distinct_capped: false,
                runs: vec![
                    ferros_core::LogRun {
                        value: "10".into(),
                        count: 3141,
                    },
                    ferros_core::LogRun {
                        value: "0".into(),
                        count: 1,
                    },
                    ferros_core::LogRun {
                        value: "10".into(),
                        count: 1858,
                    },
                ],
            },
        ],
        samples: vec![ferros_core::LogSample {
            hit: 3142,
            thread: THREAD,
            text: "3142 0".into(),
        }],
        samples_dropped: 0,
    }))
    .expect("a log_report event");
    golden(
        &crate::Event::new(report),
        r#"{"version":1,"kind":"event","event":"log_report","data":{"breakpoint_id":3,"hits":5000,"series":[{"path":"i","first":"1","last":"5000","distinct":32,"distinct_capped":true},{"path":"it.qty","first":"10","last":"10","distinct":2,"runs":[{"value":"10","count":3141},{"value":"0","count":1},{"value":"10","count":1858}]}],"samples":[{"hit":3142,"thread_id":259,"text":"3142 0"}]}}"#,
    );
}
