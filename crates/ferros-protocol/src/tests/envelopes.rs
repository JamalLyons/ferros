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
            pending: None,
            sites: vec![BreakpointSite {
                address: HexAddress(0x1_0000_3e20),
                function: Some("demo::main".into()),
                file: Some("/abs/src/main.rs".into()),
                line: Some(42),
            }],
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
        })),
        r#"{"version":1,"kind":"event","event":"launched","data":{"pid":10,"pending_breakpoints":[]}}"#,
    );
    golden(
        &Event::new(EventData::Attached(Started {
            pid: 11,
            pending_breakpoints: Vec::new(),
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
        r#"{"version":1,"kind":"error","id":8,"command":"delete","error":{"code":"breakpoint_not_found","message":"No breakpoint with id 99","detail":{"breakpoint_id":99}}}"#,
    );
    golden(
        &ErrorEnvelope::new(None, None, ErrorObject::new(ErrorCode::ParseError, "bad")),
        r#"{"version":1,"kind":"error","id":null,"command":null,"error":{"code":"parse_error","message":"bad","detail":null}}"#,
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
