//! The `notices` list on each message that carries one, and its absence when empty.

use ferros_controller::StopDetails;
use ferros_core::{StopEvent, ThreadId};

use super::golden;
use crate::agent::AgentViewOptions;
use crate::envelope::{Event, EventData, Response, ResponseData};
use crate::notice::{Notice, NoticeCode};
use crate::payloads::{Locals, Started};
use crate::stop::{Stop, StopReason};

fn notice(code: NoticeCode) -> Notice
{
    Notice::new(code, "m")
}

fn stop() -> Stop
{
    Stop {
        stop: Some(7),
        notices: vec![notice(NoticeCode::SourceStale), notice(NoticeCode::NoVariableInfo)],
        ..Stop::new(StopReason::SingleStep)
    }
}

#[test]
fn a_stop_and_its_agent_view_carry_notices()
{
    golden(
        &Event::new(EventData::Stopped(stop())),
        r#"{"version":1,"kind":"event","event":"stopped","data":{"reason":"single_step","terminal":false,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null,"stop":7,"notices":[{"code":"source_stale","message":"m"},{"code":"no_variable_info","message":"m"}]}}"#,
    );
    let json = r#"{"reason":"single_step","stop":7,"notices":[{"code":"source_stale","message":"m"},{"code":"no_variable_info","message":"m"}]}"#;
    let agent = stop().into_agent_view(&AgentViewOptions::default());
    golden(&agent, json);
    let back: Stop = serde_json::from_str(json).unwrap();
    assert_eq!(back.notices, stop().notices, "also outside the agent record");
}

#[test]
fn started_and_locals_carry_notices()
{
    let started = Started {
        pid: 10,
        pending_breakpoints: Vec::new(),
        notices: vec![notice(NoticeCode::UnverifiedCompiler)],
    };
    let data = r#"{"pid":10,"pending_breakpoints":[],"notices":[{"code":"unverified_compiler","message":"m"}]}"#;
    golden(
        &Event::new(EventData::Launched(started.clone())),
        &format!(r#"{{"version":1,"kind":"event","event":"launched","data":{data}}}"#),
    );
    golden(
        &Event::new(EventData::Attached(started)),
        &format!(r#"{{"version":1,"kind":"event","event":"attached","data":{data}}}"#),
    );
    golden(
        &Response::new(
            None,
            "locals",
            ResponseData::Locals(Locals {
                frame_index: 0,
                variables: Vec::new(),
                stop: Some(2),
                notices: vec![notice(NoticeCode::NoVariableInfo)],
            }),
        ),
        r#"{"version":1,"kind":"response","id":null,"command":"locals","type":"locals","data":{"frame_index":0,"variables":[],"stop":2,"notices":[{"code":"no_variable_info","message":"m"}]}}"#,
    );
}

/// The details' notices go on the stop, and one it has already is not repeated.
#[test]
fn a_stop_takes_the_notices_of_its_details_once()
{
    let details = StopDetails {
        notices: vec![notice(NoticeCode::SourceStale)],
        ..StopDetails::default()
    };
    let mut stop = Stop::from(StopEvent::SingleStep {
        thread: ThreadId::new(1),
    })
    .with_details(&details);
    assert_eq!(stop.notices, details.notices);
    stop.add_notices(&[notice(NoticeCode::SourceStale), notice(NoticeCode::NoVariableInfo)]);
    assert_eq!(
        stop.notices,
        [notice(NoticeCode::SourceStale), notice(NoticeCode::NoVariableInfo)]
    );
}
