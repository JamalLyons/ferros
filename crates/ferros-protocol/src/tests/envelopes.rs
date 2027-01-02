//! Request, response, event and error envelopes, and the `Message` line form.

use super::golden;
use super::objects::SAMPLE_FRAME_JSON;
use crate::breakpoint::{Breakpoint, BreakpointLocation, BreakpointSite};
use crate::envelope::{ErrorEnvelope, Event, EventData, Message, Request, RequestArgs, RequestId, Response, ResponseData};
use crate::error::{ErrorCode, ErrorDetail, ErrorObject};
use crate::hex::HexAddress;
use crate::payloads::{BreakpointDeleted, Continued, FrameSelected, Output, OutputStream, Started};
use crate::stop::{Stop, StopReason};

#[test]
fn request()
{
    let request = Request {
        id: Some(RequestId::Number(7)),
        args: Some(RequestArgs::Text("src/main.rs:42".into())),
        ..Request::new("break")
    };
    golden(&request, r#"{"version":1,"id":7,"command":"break","args":"src/main.rs:42"}"#);

    let minimal = Request::from_line(r#"{"command":"status"}"#).unwrap();
    assert_eq!(minimal, Request::new("status"));

    let structured = Request::from_line(r#"{"id":"a","command":"memory","args":{"address":"0x10","len":4}}"#).unwrap();
    assert_eq!(structured.id, Some(RequestId::from("a")));
    let Some(RequestArgs::Structured(args)) = structured.args else {
        panic!("structured args");
    };
    assert_eq!(args["len"], 4);
}

#[test]
fn request_errors()
{
    assert_eq!(Request::from_line("{nope").unwrap_err().code, ErrorCode::ParseError);
    assert_eq!(Request::from_line(r#"{"id":1}"#).unwrap_err().code, ErrorCode::InvalidRequest);
    assert_eq!(
        Request::from_line(r#"{"version":2,"command":"status"}"#).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
}

#[test]
fn response_breakpoint()
{
    let response = Response::new(
        Some(RequestId::Number(7)),
        "break",
        ResponseData::Breakpoint(Breakpoint {
            id: 1,
            location: BreakpointLocation::Line {
                file: "src/main.rs".into(),
                line: 42,
            },
            enabled: true,
            hit_count: 0,
            hit_condition: None,
            condition: None,
            log_message: None,
            collect: false,
            collect_where: None,
            pending: None,
            sites: vec![BreakpointSite {
                address: HexAddress(0x1_0000_3e20),
                function: Some("demo::main".into()),
                file: Some("/abs/src/main.rs".into()),
                line: Some(42),
                image: None,
            }],
            hardware: false,
        }),
    );
    golden(
        &response,
        r#"{"version":1,"kind":"response","id":7,"command":"break","type":"breakpoint","data":{"id":1,"location":{"kind":"line","file":"src/main.rs","line":42},"enabled":true,"hit_count":0,"pending":null,"sites":[{"address":"0x100003e20","function":"demo::main","file":"/abs/src/main.rs","line":42}]}}"#,
    );
}

#[test]
fn response_type_names()
{
    let response = Response::new(None, "delete", ResponseData::BreakpointDeleted(BreakpointDeleted { id: 4 }));
    golden(
        &response,
        r#"{"version":1,"kind":"response","id":null,"command":"delete","type":"breakpoint_deleted","data":{"id":4}}"#,
    );
    let frame = Response::new(
        Some(RequestId::from("x")),
        "frame",
        ResponseData::FrameSelected(FrameSelected {
            frame: super::objects::frame(),
        }),
    );
    golden(
        &frame,
        &format!(
            r#"{{"version":1,"kind":"response","id":"x","command":"frame","type":"frame_selected","data":{{"frame":{SAMPLE_FRAME_JSON}}}}}"#
        ),
    );
    let stop = Response::new(
        None,
        "kill",
        ResponseData::Stop(Stop {
            signal: Some(9),
            ..Stop::new(StopReason::Killed)
        }),
    );
    golden(
        &stop,
        r#"{"version":1,"kind":"response","id":null,"command":"kill","type":"stop","data":{"reason":"killed","terminal":true,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":9,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}}"#,
    );
}

#[test]
fn events()
{
    golden(
        &Event::new(EventData::Output(Output {
            stream: OutputStream::Stdout,
            text: "counter = 3\n".into(),
        })),
        r#"{"version":1,"kind":"event","event":"output","data":{"stream":"stdout","text":"counter = 3\n"}}"#,
    );
    golden(
        &Event::new(EventData::Continued(Continued::all())),
        r#"{"version":1,"kind":"event","event":"continued","data":{"all_threads":true,"thread_id":null}}"#,
    );
    golden(
        &Event::new(EventData::Launched(Started {
            pid: 10,
            pending_breakpoints: Vec::new(),
            notices: Vec::new(),
        })),
        r#"{"version":1,"kind":"event","event":"launched","data":{"pid":10,"pending_breakpoints":[]}}"#,
    );
    golden(
        &Event::new(EventData::Attached(Started {
            pid: 11,
            pending_breakpoints: Vec::new(),
            notices: Vec::new(),
        })),
        r#"{"version":1,"kind":"event","event":"attached","data":{"pid":11,"pending_breakpoints":[]}}"#,
    );
    golden(
        &Event::new(EventData::Stopped(Stop {
            thread_id: Some(1),
            ..Stop::new(StopReason::Interrupted)
        })),
        r#"{"version":1,"kind":"event","event":"stopped","data":{"reason":"interrupted","terminal":false,"thread_id":1,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}}"#,
    );
}

#[test]
fn error_envelope()
{
    let error = ErrorEnvelope::new(
        Some(RequestId::Number(8)),
        Some("delete".into()),
        ErrorObject::new(ErrorCode::BreakpointNotFound, "No breakpoint with id 99").with_detail(ErrorDetail {
            breakpoint_id: Some(99),
            ..ErrorDetail::default()
        }),
    );
    golden(
        &error,
        r#"{"version":1,"kind":"error","id":8,"command":"delete","error":{"code":"breakpoint_not_found","message":"No breakpoint with id 99","detail":{"breakpoint_id":99,"remedy":"Run `breakpoints` to list the breakpoint ids."}}}"#,
    );
    golden(
        &ErrorEnvelope::new(None, None, ErrorObject::new(ErrorCode::InvalidRequest, "bad")),
        r#"{"version":1,"kind":"error","id":null,"command":null,"error":{"code":"invalid_request","message":"bad","detail":null}}"#,
    );
}

#[test]
fn message_lines_dispatch_on_kind()
{
    let lines = [
        r#"{"version":1,"kind":"response","id":null,"command":"delete","type":"breakpoint_deleted","data":{"id":4}}"#,
        r#"{"version":1,"kind":"event","event":"continued","data":{"all_threads":true,"thread_id":null}}"#,
        r#"{"version":1,"kind":"error","id":null,"command":null,"error":{"code":"parse_error","message":"bad","detail":null}}"#,
    ];
    let messages: Vec<Message> = lines.iter().map(|line| Message::from_line(line).unwrap()).collect();
    assert!(matches!(messages[0], Message::Response(_)));
    assert!(matches!(messages[1], Message::Event(_)));
    assert!(matches!(messages[2], Message::Error(_)));
    for (message, line) in messages.iter().zip(lines) {
        assert_eq!(message.to_line(), line);
    }
    // A response without `kind` is not a message.
    assert!(
        Message::from_line(r#"{"version":1,"id":null,"command":"delete","type":"breakpoint_deleted","data":{"id":4}}"#)
            .is_err()
    );
}

/// The full JSON of `data` inside a response to `command` with id 1.
fn response_json(command: &str, type_name: &str, data: &str) -> String
{
    format!(r#"{{"version":1,"kind":"response","id":1,"command":"{command}","type":"{type_name}","data":{data}}}"#)
}

/// Every [`ResponseData`] variant pins its `type` tag and its `data` inside the envelope.
#[test]
#[allow(clippy::too_many_lines, reason = "one case per `ResponseData` variant")]
fn every_response_type()
{
    use super::objects::{VARIABLE_JSON, frame, variable};
    use super::payloads::{PENDING_JSON, pending_breakpoint};
    use crate::payloads::{
        Backtrace, BreakpointToggled, BreakpointsList, Globals, Help, HelpEntry, ImagesList, Locals, Memory, Ownership,
        Print, Quit, QuitAction, RegisterSet, RegisterValue, State, Status, ThreadEntry, ThreadSelected, ThreadsList,
        ValueChildrenPage,
    };

    let cases: Vec<(&str, ResponseData, &str, String)> = vec![
        (
            "kill",
            ResponseData::Stop(Stop::new(StopReason::Exited)),
            "stop",
            r#"{"reason":"exited","terminal":true,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}"#.into(),
        ),
        (
            "run",
            ResponseData::Launched(Started {
                pid: 7,
                pending_breakpoints: vec![pending_breakpoint()],
                notices: Vec::new(),
            }),
            "launched",
            format!(r#"{{"pid":7,"pending_breakpoints":[{PENDING_JSON}]}}"#),
        ),
        (
            "status",
            ResponseData::Status(Status {
                state: State::Running,
                pid: Some(7),
                ownership: Some(Ownership::Launched),
                selected_thread: None,
                at_entry: false,
                last_stop: None,
            }),
            "status",
            r#"{"state":"running","pid":7,"ownership":"launched","selected_thread":null,"at_entry":false,"last_stop":null}"#.into(),
        ),
        (
            "quit",
            ResponseData::Quit(Quit {
                action: QuitAction::Detached,
                pid: Some(7),
            }),
            "quit",
            r#"{"action":"detached","pid":7}"#.into(),
        ),
        (
            "break",
            ResponseData::Breakpoint(pending_breakpoint()),
            "breakpoint",
            PENDING_JSON.into(),
        ),
        (
            "delete",
            ResponseData::BreakpointDeleted(BreakpointDeleted { id: 2 }),
            "breakpoint_deleted",
            r#"{"id":2}"#.into(),
        ),
        (
            "disable",
            ResponseData::BreakpointToggled(BreakpointToggled { id: 2, enabled: false }),
            "breakpoint_toggled",
            r#"{"id":2,"enabled":false}"#.into(),
        ),
        (
            "breakpoints",
            ResponseData::BreakpointsList(BreakpointsList {
                breakpoints: vec![pending_breakpoint()],
            }),
            "breakpoints_list",
            format!(r#"{{"breakpoints":[{PENDING_JSON}]}}"#),
        ),
        (
            "catch",
            ResponseData::Catch(crate::payloads::Catch {
                panic: true,
                err: Some(crate::payloads::ErrorCatch::On),
                discarded_chains: None,
                notices: Vec::new(),
            }),
            "catch",
            r#"{"panic":true,"err":"on"}"#.into(),
        ),
        (
            "step-filter",
            ResponseData::StepFilter(crate::payloads::StepFilter {
                step_filter: crate::payloads::StepFilterLevel::Deps,
            }),
            "step_filter",
            r#"{"step_filter":"deps"}"#.into(),
        ),
        (
            "handle",
            ResponseData::Signals(crate::payloads::Signals {
                signals: vec![crate::payloads::SignalRule {
                    signal: 20,
                    name: Some("SIGCHLD".into()),
                    action: crate::payloads::SignalAction::Pass,
                }],
            }),
            "signals",
            r#"{"signals":[{"signal":20,"name":"SIGCHLD","action":"pass"}]}"#.into(),
        ),
        (
            "registers",
            ResponseData::Registers(RegisterSet {
                thread_id: 5,
                architecture: "arm64".into(),
                pc: HexAddress(0x1000),
                sp: HexAddress(0x2000),
                fp: HexAddress(0x2010),
                lr: None,
                status_name: "cpsr".into(),
                status: HexAddress(0),
                general: vec![RegisterValue {
                    name: "x0".into(),
                    value: HexAddress(1),
                }],
            }),
            "registers",
            r#"{"thread_id":5,"architecture":"arm64","pc":"0x1000","sp":"0x2000","fp":"0x2010","lr":null,"status_name":"cpsr","status":"0x0","general":[{"name":"x0","value":"0x1"}]}"#.into(),
        ),
        (
            "memory",
            ResponseData::Memory(Memory {
                address: HexAddress(0x10),
                length: 1,
                hex: "ab".into(),
            }),
            "memory",
            r#"{"address":"0x10","length":1,"hex":"ab"}"#.into(),
        ),
        (
            "threads",
            ResponseData::ThreadsList(ThreadsList {
                selected_thread: Some(5),
                threads: vec![ThreadEntry {
                    index: 0,
                    thread_id: 5,
                    selected: true,
                    name: None,
                    stop_reason: None,
                }],
            }),
            "threads_list",
            r#"{"selected_thread":5,"threads":[{"index":0,"thread_id":5,"selected":true}]}"#.into(),
        ),
        (
            "thread",
            ResponseData::ThreadSelected(ThreadSelected {
                index: Some(0),
                thread_id: Some(5),
            }),
            "thread_selected",
            r#"{"index":0,"thread_id":5}"#.into(),
        ),
        (
            "backtrace",
            ResponseData::Backtrace(Backtrace {
                thread_id: 259,
                frames: vec![frame()],
                stop: None,
                hidden: None,
            }),
            "backtrace",
            format!(r#"{{"thread_id":259,"frames":[{SAMPLE_FRAME_JSON}]}}"#),
        ),
        (
            "frame",
            ResponseData::FrameSelected(FrameSelected { frame: frame() }),
            "frame_selected",
            format!(r#"{{"frame":{SAMPLE_FRAME_JSON}}}"#),
        ),
        (
            "images",
            ResponseData::ImagesList(ImagesList { images: Vec::new() }),
            "images_list",
            r#"{"images":[]}"#.into(),
        ),
        (
            "help",
            ResponseData::Help(Help {
                commands: vec![HelpEntry {
                    name: "next".into(),
                    aliases: vec!["n".into()],
                    summary: "step over".into(),
                    help: None,
                }],
            }),
            "help",
            r#"{"commands":[{"name":"next","aliases":["n"],"summary":"step over","help":null}]}"#.into(),
        ),
        (
            "locals",
            ResponseData::Locals(Locals {
                frame_index: 0,
                variables: vec![variable()],
                stop: None,
                notices: Vec::new(),
            }),
            "locals",
            format!(r#"{{"frame_index":0,"variables":[{VARIABLE_JSON}]}}"#),
        ),
        (
            "print",
            ResponseData::Print(Print {
                path: "items".into(),
                is_static: false,
                static_name: None,
                variable: variable(),
                stop: None,
            }),
            "print",
            format!(r#"{{"path":"items","is_static":false,"static_name":null,"variable":{VARIABLE_JSON}}}"#),
        ),
        (
            "globals",
            ResponseData::Globals(Globals {
                filter: None,
                statics: Vec::new(),
            }),
            "globals",
            r#"{"filter":null,"statics":[]}"#.into(),
        ),
        (
            "children",
            ResponseData::ValueChildren(ValueChildrenPage {
                handle: 4,
                start: 0,
                total: None,
                children: vec![variable()],
                stop: None,
            }),
            "value_children",
            format!(r#"{{"handle":4,"start":0,"total":null,"children":[{VARIABLE_JSON}]}}"#),
        ),
        (
            "tasks",
            ResponseData::AsyncTasksList(crate::async_task::AsyncTasksList {
                runtime: Some("tokio".into()),
                tasks: Vec::new(),
                diagnostic: None,
                stop: None,
            }),
            "async_tasks_list",
            r#"{"runtime":"tokio","tasks":[]}"#.into(),
        ),
        (
            "tasks",
            ResponseData::AsyncTaskChains(crate::async_task::AsyncTaskChains {
                runtime: Some("tokio".into()),
                groups: vec![crate::async_task::AsyncTaskGroup {
                    ids: vec![1, 2],
                    state: crate::async_task::AsyncTaskState::Idle,
                    function: Some("app::leaf".into()),
                    at: Some("src/main.rs:4".into()),
                    root: None,
                }],
                diagnostic: None,
                stop: None,
            }),
            "async_task_chains",
            r#"{"runtime":"tokio","groups":[{"ids":[1,2],"state":"idle","function":"app::leaf","at":"src/main.rs:4"}]}"#.into(),
        ),
        (
            "async_backtrace",
            ResponseData::AsyncBacktrace(crate::async_task::AsyncBacktrace {
                task_id: 7,
                frames: Vec::new(),
            }),
            "async_backtrace",
            r#"{"task_id":7,"frames":[]}"#.into(),
        ),
    ];
    let tags: std::collections::HashSet<_> = cases.iter().map(|case| case.2).collect();
    assert_eq!(tags.len(), 26, "one case per ResponseData variant");
    for (command, data, type_name, json) in cases {
        golden(
            &Response::new(Some(RequestId::Number(1)), command, data),
            &response_json(command, type_name, &json),
        );
    }
}

/// Every [`EventData`] variant pins its `event` tag and its `data` inside the envelope.
#[test]
#[allow(clippy::too_many_lines, reason = "one case per `EventData` variant")]
fn every_event_type()
{
    use super::payloads::{PENDING_JSON, pending_breakpoint};
    use crate::payloads::{BreakpointEvent, BreakpointEventReason, ExitReason, Exited, OutputDropped};

    let started = || Started {
        pid: 3,
        pending_breakpoints: Vec::new(),
        notices: Vec::new(),
    };
    let cases: Vec<(EventData, &str, String)> = vec![
        (
            EventData::Launched(started()),
            "launched",
            r#"{"pid":3,"pending_breakpoints":[]}"#.into(),
        ),
        (
            EventData::Attached(started()),
            "attached",
            r#"{"pid":3,"pending_breakpoints":[]}"#.into(),
        ),
        (
            EventData::Stopped(Stop {
                thread_id: Some(5),
                breakpoint_id: Some(1),
                pc: Some(HexAddress(0x1000)),
                ..Stop::new(StopReason::Breakpoint)
            }),
            "stopped",
            r#"{"reason":"breakpoint","terminal":false,"thread_id":5,"pc":"0x1000","breakpoint_id":1,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}"#.into(),
        ),
        (
            EventData::Continued(Continued::thread(ferros_core::ThreadId::new(5))),
            "continued",
            r#"{"all_threads":false,"thread_id":5}"#.into(),
        ),
        (
            EventData::Exited(Exited { signal_name: None,
                reason: ExitReason::Exited,
                exit_code: Some(0),
                signal: None,
                detail: None,
            }),
            "exited",
            r#"{"reason":"exited","exit_code":0,"signal":null}"#.into(),
        ),
        (
            EventData::Output(Output {
                stream: OutputStream::Stderr,
                text: "oops\n".into(),
            }),
            "output",
            r#"{"stream":"stderr","text":"oops\n"}"#.into(),
        ),
        (
            EventData::OutputDropped(OutputDropped { bytes: 42 }),
            "output_dropped",
            r#"{"bytes":42}"#.into(),
        ),
        (
            EventData::Breakpoint(BreakpointEvent {
                reason: BreakpointEventReason::New,
                breakpoint: pending_breakpoint(),
            }),
            "breakpoint",
            format!(r#"{{"reason":"new","breakpoint":{PENDING_JSON}}}"#),
        ),
    ];
    let tags: std::collections::HashSet<_> = cases.iter().map(|case| case.1).collect();
    assert_eq!(tags.len(), 8, "one case per EventData variant");
    for (data, event, json) in cases {
        golden(
            &Event::new(data),
            &format!(r#"{{"version":1,"kind":"event","event":"{event}","data":{json}}}"#),
        );
    }
}
