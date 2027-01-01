//! Messages from a newer ferros ("How v1 Grows" in `docs/design/interface-layer.md`): an
//! unknown field is ignored, an unknown value keeps its text, and requests stay strict.

use std::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::golden;
use crate::agent::AgentStop;
use crate::async_task::{AsyncTaskState, CoroutineState};
use crate::breakpoint::{BreakpointLocation, HitCondition};
use crate::dap::requests::{AttachArguments, LaunchArguments};
use crate::envelope::{ErrorEnvelope, Event, EventData, Message, Response, ResponseData};
use crate::error::ErrorCode;
use crate::failure_report::TestOutcome;
use crate::frame::{FrameKind, FrameOrigin, FrameStatus, SymbolLanguage, SymbolSource};
use crate::notice::{Notice, NoticeCode};
use crate::params::{BacktraceParams, BreakParams, decode};
use crate::payloads::{
    BreakpointEventReason, BuildIdInfo, DeltaFallback, ErrorCatch, ErrorRecording, ExitReason, HiddenFrames, ImageRole,
    OutputStream, Ownership, QueryAnswer, QuitAction, SignalAction, State, StepFilterLevel,
};
use crate::stop::{FaultCause, FaultKind, Stop, StopReason};
use crate::variable::VariableScope;

const DESIGN: &str = include_str!("../../../../docs/design/interface-layer.md");

/// A v1 stop with every field of today, as JSON.
fn v1_stop() -> Value
{
    json!({
        "reason": "breakpoint", "terminal": false, "thread_id": 5, "pc": "0x1000", "breakpoint_id": 1,
        "signal": null, "suppressed": null, "fault_kind": null, "exit_code": null, "detail": "d",
        "location": {"function": "demo::main", "file": "/abs/main.rs", "line": 4}, "source_line": "let x = 1;",
        "stop": 7, "notices": [{"code": "source_stale", "message": "m"}],
        "locals": [{
            "name": "x", "type_name": "i32", "value": "1", "available": true, "unavailable_reason": null,
            "address": null, "scope": "local", "children_handle": null, "has_children": false
        }]
    })
}

/// An agent record with a part of each kind, as JSON.
fn agent_stop() -> Value
{
    json!({
        "reason": "breakpoint", "breakpoint_id": 1, "function": "main", "at": "src/main.rs:4", "stop": 7,
        "notices": [{"code": "source_stale", "message": "m"}],
        "operands": {"b": "2", "a": "1"},
        "frames": [{"index": 0, "function": "main", "at": "src/main.rs:4"}],
        "locals": [{"name": "x", "value": "1", "type": "i32", "h": "7.1"}],
        "changed": {"y": "1->2", "z": {"old": "[]", "new": "[1]", "h": "7.2"}},
        "pins": [{"path": "p", "value": "3"}]
    })
}

/// `value` with an unknown field in every object but `operands` and `changed`, whose keys
/// are paths.
fn with_unknown_fields(value: &Value) -> Value
{
    match value {
        Value::Object(fields) => {
            let mut fields: serde_json::Map<String, Value> = fields
                .iter()
                .map(|(key, value)| match key.as_str() {
                    "operands" | "changed" if value.is_object() => {
                        let entries = value.as_object().unwrap().iter();
                        let entries = entries.map(|(path, value)| (path.clone(), with_unknown_fields(value)));
                        (key.clone(), Value::Object(entries.collect()))
                    }
                    _ => (key.clone(), with_unknown_fields(value)),
                })
                .collect();
            fields.insert("added_later".into(), json!({"nested": [1, null]}));
            Value::Object(fields)
        }
        Value::Array(items) => items.iter().map(with_unknown_fields).collect(),
        other => other.clone(),
    }
}

/// Read `value` from text, as a client does, so the field order is the wire's.
fn read<T: DeserializeOwned>(value: &Value) -> serde_json::Result<T>
{
    serde_json::from_str(&value.to_string())
}

#[test]
fn both_stop_shapes_ignore_unknown_fields()
{
    let plain: Stop = read(&v1_stop()).unwrap();
    assert!(plain.agent.is_none());
    assert_eq!(plain.location.as_ref().unwrap().line, Some(4));
    assert_eq!(plain.bundle.as_ref().unwrap().locals.as_ref().unwrap()[0].name, "x");
    let grown: Stop = read(&with_unknown_fields(&v1_stop())).unwrap();
    assert_eq!(grown, plain);

    let plain: Stop = read(&agent_stop()).unwrap();
    let agent: &AgentStop = plain.agent.as_deref().expect("an agent record");
    assert_eq!(agent.at.as_deref(), Some("src/main.rs:4"));
    assert_eq!(agent.changed.as_ref().unwrap().0.len(), 2);
    let grown: Stop = read(&with_unknown_fields(&agent_stop())).unwrap();
    assert_eq!(grown, plain);
}

/// The path maps of an agent record keep the wire's order, which is the source's.
#[test]
fn an_agent_record_keeps_the_order_of_its_operands()
{
    let line = r#"{"reason":"breakpoint","added_later":1,"operands":{"b":"2","a":"1"}}"#;
    let stop: Stop = serde_json::from_str(line).unwrap();
    assert_eq!(
        serde_json::to_string(&stop).unwrap(),
        r#"{"reason":"breakpoint","operands":{"b":"2","a":"1"}}"#
    );
}

/// `terminal` picks the shape, so a v1 stop with a bad field is an error, not an agent
/// record that lost its `location`.
#[test]
fn a_malformed_v1_stop_is_not_an_agent_record()
{
    for (field, bad) in [
        ("terminal", json!("no")),
        ("terminal", Value::Null),
        ("location", json!(3)),
        ("locals", json!(3)),
        ("notices", json!([{"code": "source_stale"}])),
    ] {
        let mut stop = v1_stop();
        stop[field] = bad;
        assert!(read::<Stop>(&stop).is_err(), "{stop}");
    }
}

#[test]
fn an_unknown_reason_is_terminal_only_when_the_message_says_so()
{
    let forked = StopReason::Unrecognized("forked".into());
    for terminal in [false, true] {
        let mut stop = v1_stop();
        stop["reason"] = json!("forked");
        stop["terminal"] = json!(terminal);
        let stop: Stop = read(&stop).unwrap();
        assert_eq!((&stop.reason, stop.terminal), (&forked, terminal));
        assert_eq!(serde_json::to_value(&stop).unwrap()["reason"], "forked");
    }
    let mut stop = agent_stop();
    stop["reason"] = json!("forked");
    let back: Stop = read(&stop).unwrap();
    assert_eq!((&back.reason, back.terminal), (&forked, false));
    assert_eq!(serde_json::to_value(&back).unwrap(), stop);
    assert!(!Stop::new(forked).terminal);
}

/// One new value fails neither the stop around it nor the fields beside it.
#[test]
fn unknown_values_inside_a_stop_keep_the_rest()
{
    let mut stop = v1_stop();
    stop["reason"] = json!("fault");
    stop["fault_kind"] = json!("bus_error");
    stop["fault_cause"] = json!("wrong_tag");
    stop["locals"][0]["scope"] = json!("upvalue");
    stop["delta_fallback"] = json!("evicted");
    stop["notices"][0]["code"] = json!("added_later");
    let back: Stop = read(&stop).unwrap();
    assert_eq!(back.fault_kind, Some(FaultKind::Unrecognized("bus_error".into())));
    assert_eq!(back.fault_cause, Some(FaultCause::Unrecognized("wrong_tag".into())));
    assert_eq!(
        back.notices,
        [Notice::new(NoticeCode::Unrecognized("added_later".into()), "m")]
    );
    let bundle = back.bundle.as_deref().expect("the bundle");
    assert_eq!(
        bundle.locals.as_ref().unwrap()[0].scope,
        Some(VariableScope::Unrecognized("upvalue".into()))
    );
    assert_eq!(serde_json::to_value(&back).unwrap(), stop);
}

#[test]
fn unknown_event_and_response_names_keep_their_text_and_payload()
{
    golden(
        &Message::Event(Event::new(EventData::Unrecognized {
            name: "module_loaded".into(),
            data: json!({"path": "/lib/x"}),
        })),
        r#"{"version":1,"kind":"event","event":"module_loaded","data":{"path":"/lib/x"}}"#,
    );
    golden(
        &Message::Response(Response::new(
            None,
            "sources",
            ResponseData::Unrecognized {
                name: "sources_list".into(),
                data: json!({"sources": []}),
            },
        )),
        r#"{"version":1,"kind":"response","id":null,"command":"sources","type":"sources_list","data":{"sources":[]}}"#,
    );
    // Unknown fields of the envelope itself are ignored, and `data` may be missing.
    let line = r#"{"version":1,"kind":"event","seq":4,"event":"tick"}"#;
    let Message::Event(event) = Message::from_line(line).unwrap() else {
        panic!("an event");
    };
    assert_eq!(
        event.data,
        EventData::Unrecognized {
            name: "tick".into(),
            data: Value::Null
        }
    );
}

/// A client that skips unknown events must not skip a `stopped` it failed to read.
#[test]
fn a_known_name_with_a_malformed_payload_is_an_error()
{
    for name in EventData::NAMES {
        let line = json!({"version": 1, "kind": "event", "event": name, "data": 17});
        assert!(read::<Message>(&line).is_err(), "{line}");
    }
    for name in ResponseData::NAMES {
        let line = json!({"version": 1, "kind": "response", "command": "c", "type": name, "data": 17});
        assert!(read::<Message>(&line).is_err(), "{line}");
    }
    for kind in ["line", "function", "address"] {
        assert!(read::<BreakpointLocation>(&json!({"kind": kind})).is_err(), "{kind}");
    }
    for op in ["equal", "greater_or_equal", "multiple"] {
        assert!(read::<HitCondition>(&json!({"op": op})).is_err(), "{op}");
    }
    // An absent `Option` reads as `None`, so `extreme` needs a wrong type to fail.
    for kind in ["node", "count", "keys", "nodes", "extreme", "variants"] {
        let answer = json!({"kind": kind, "variable": 1, "count": "x", "keys": 1, "nodes": 1, "counts": 1});
        assert!(read::<QueryAnswer>(&answer).is_err(), "{kind}");
    }
    assert!(read::<BuildIdInfo>(&json!({"kind": "known"})).is_err());
    assert!(read::<CoroutineState>(&json!({"kind": "suspended"})).is_err());
}

/// `text` is unknown to `T`: it reads as `value` and writes the same text.
#[track_caller]
fn open_name<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    golden(value, r#""added_later""#);
    // Only a string is a value of the list.
    assert!(serde_json::from_str::<T>("3").is_err(), "{value:?}");
}

#[test]
fn every_open_list_keeps_an_unknown_name()
{
    let text = || String::from("added_later");
    open_name(&StopReason::Unrecognized(text()));
    open_name(&FaultKind::Unrecognized(text()));
    open_name(&FaultCause::Unrecognized(text()));
    open_name(&ErrorCode::Unrecognized(text()));
    open_name(&FrameKind::Unrecognized(text()));
    open_name(&SymbolSource::Unrecognized(text()));
    open_name(&SymbolLanguage::Unrecognized(text()));
    open_name(&FrameStatus::Unrecognized(text()));
    open_name(&FrameOrigin::Unrecognized(text()));
    open_name(&VariableScope::Unrecognized(text()));
    open_name(&AsyncTaskState::Unrecognized(text()));
    open_name(&OutputStream::Unrecognized(text()));
    open_name(&BreakpointEventReason::Unrecognized(text()));
    open_name(&State::Unrecognized(text()));
    open_name(&Ownership::Unrecognized(text()));
    open_name(&QuitAction::Unrecognized(text()));
    open_name(&StepFilterLevel::Unrecognized(text()));
    open_name(&SignalAction::Unrecognized(text()));
    open_name(&ErrorCatch::Unrecognized(text()));
    open_name(&ErrorRecording::Unrecognized(text()));
    open_name(&ImageRole::Unrecognized(text()));
    open_name(&DeltaFallback::Unrecognized(text()));
    open_name(&TestOutcome::Unrecognized(text()));

    // `unknown` is a name of these lists, not a value this build does not know.
    assert_eq!(read::<FrameOrigin>(&json!("unknown")).unwrap(), FrameOrigin::Unknown);
    assert_eq!(read::<SymbolLanguage>(&json!("unknown")).unwrap(), SymbolLanguage::Unknown);
}

#[test]
fn every_open_tagged_object_keeps_an_unknown_tag_and_its_fields()
{
    let fields = || json!({"a": 1, "b": "x"}).as_object().unwrap().clone();
    let kind = || String::from("added_later");
    let json = r#"{"kind":"added_later","a":1,"b":"x"}"#;
    golden(
        &BreakpointLocation::Unrecognized {
            kind: kind(),
            fields: fields(),
        },
        json,
    );
    golden(
        &CoroutineState::Unrecognized {
            kind: kind(),
            fields: fields(),
        },
        json,
    );
    golden(
        &BuildIdInfo::Unrecognized {
            kind: kind(),
            fields: fields(),
        },
        json,
    );
    golden(
        &QueryAnswer::Unrecognized {
            kind: kind(),
            fields: fields(),
        },
        json,
    );
    let condition = HitCondition::Unrecognized {
        op: kind(),
        fields: fields(),
    };
    golden(&condition, r#"{"op":"added_later","a":1,"b":"x"}"#);
    assert_eq!(condition.to_string(), "added_later");
}

/// What the engine cannot act on does not turn into something it can.
#[test]
fn unknown_values_do_not_convert_to_engine_types()
{
    let fields = serde_json::Map::new;
    let location = BreakpointLocation::Unrecognized {
        kind: "regex".into(),
        fields: fields(),
    };
    let error = ferros_core::BreakpointLocation::try_from(&location).unwrap_err();
    assert!(error.to_string().contains("regex"), "{error}");
    let condition = HitCondition::Unrecognized {
        op: "less".into(),
        fields: fields(),
    };
    let error = ferros_core::HitCondition::try_from(&condition).unwrap_err();
    assert!(error.to_string().contains("less"), "{error}");
    let error = ferros_core::StepFilter::try_from(&StepFilterLevel::Unrecognized("crate".into())).unwrap_err();
    assert!(error.to_string().contains("crate"), "{error}");

    let mut hidden = HiddenFrames::default();
    hidden.add(&FrameOrigin::Unrecognized("generated".into()));
    assert_eq!((hidden.unknown, hidden.total()), (1, 1));
}

#[test]
fn an_unknown_error_code_keeps_its_text_message_and_remedy()
{
    let line = r#"{"version":1,"kind":"error","id":1,"command":"break","error":{"code":"quota_exceeded","message":"m","detail":{"remedy":"r","reason":"forked","added_later":1}}}"#;
    let Message::Error(ErrorEnvelope { error, .. }) = Message::from_line(line).unwrap() else {
        panic!("an error");
    };
    assert_eq!(error.code, ErrorCode::Unrecognized("quota_exceeded".into()));
    assert_eq!((error.code.as_str(), error.code.remedy()), ("quota_exceeded", None));
    assert_eq!(error.code.json_rpc_code(), ErrorCode::InternalError.json_rpc_code());
    assert_eq!(error.to_string(), "quota_exceeded: m");
    assert_eq!(error.remedy(), Some("r"));
    assert_eq!(error.detail.unwrap().reason, Some(StopReason::Unrecognized("forked".into())));
}

/// The lists the contract closes.
#[test]
fn closed_lists_refuse_an_unknown_name()
{
    assert!(read::<ExitReason>(&json!("vanished")).is_err());
    assert!(Message::from_line(r#"{"version":1,"kind":"notice","event":"tick","data":{}}"#).is_err());
}

/// The types that responses keep open are refused in a request, with the same text as
/// before they opened.
#[test]
fn requests_stay_strict()
{
    for (args, needle) in [
        (
            json!({"function": "f", "hit_condition": {"op": "less", "count": 1}}),
            "unknown variant `less`, expected one of `equal`, `greater_or_equal`, `multiple`",
        ),
        (
            json!({"function": "f", "hit_condition": {"op": "equal"}}),
            "missing field `count`",
        ),
        (
            json!({"function": "f", "hit_condition": "equal"}),
            "expected internally tagged enum HitCondition",
        ),
        (json!({"function": "f", "added_later": 1}), "unknown field `added_later`"),
    ] {
        let error = decode::<BreakParams>(args.as_object().unwrap()).unwrap_err();
        assert!(error.contains(needle), "{error}");
    }
    let error = decode::<BacktraceParams>(json!({"origin": "generated"}).as_object().unwrap()).unwrap_err();
    assert!(
        error.contains("unknown variant `generated`, expected one of `user`, `std`, `dependency`, `unknown`"),
        "{error}"
    );
    for action in ["ignore", "Pass"] {
        let signals = json!({"SIGCHLD": action});
        let launch = read::<LaunchArguments>(&json!({"program": "p", "signals": signals})).unwrap_err();
        let attach = read::<AttachArguments>(&json!({"pid": 1, "signals": signals})).unwrap_err();
        for error in [launch, attach] {
            let expected = format!("unknown variant `{action}`, expected `stop` or `pass`");
            assert!(error.to_string().contains(&expected), "{error}");
        }
    }
    let launch: LaunchArguments = read(&json!({"program": "p", "signals": {"SIGCHLD": "stop", "SIGUSR1": "pass"}})).unwrap();
    assert_eq!(launch.signals["SIGCHLD"], SignalAction::Stop);
    assert_eq!(launch.signals["SIGUSR1"], SignalAction::Pass);
    for (name, origin) in [
        ("user", FrameOrigin::User),
        ("std", FrameOrigin::Std),
        ("dependency", FrameOrigin::Dependency),
        ("unknown", FrameOrigin::Unknown),
    ] {
        let params: BacktraceParams = decode(json!({"origin": name}).as_object().unwrap()).unwrap();
        assert_eq!(params.origin, Some(origin));
    }
}

/// The backticked JSON strings (`` `"name"` ``) of the design document's line that starts
/// with `prefix`.
fn documented(prefix: &str) -> Vec<&'static str>
{
    let line = DESIGN
        .lines()
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("interface-layer.md has no line starting {prefix:?}"));
    line.split("`\"")
        .skip(1)
        .filter_map(|rest| rest.split("\"`").next())
        .collect()
}

/// The snake-case names of the tuple variants of `pub enum <name>` in `envelope.rs`.
fn declared(name: &str) -> Vec<String>
{
    let source = include_str!("../envelope.rs");
    let body = source.split(&format!("pub enum {name}\n{{\n")).nth(1).expect("the enum");
    let body = body.split("\n}\n").next().expect("its end");
    body.lines()
        .filter_map(|line| line.strip_prefix("    ")?.split_once('('))
        .filter(|(variant, _)| variant.chars().all(char::is_alphanumeric))
        .map(|(variant, _)| {
            let mut snake = String::new();
            for letter in variant.chars() {
                if letter.is_uppercase() && !snake.is_empty() {
                    snake.push('_');
                }
                snake.extend(letter.to_lowercase());
            }
            snake
        })
        .collect()
}

/// A variant missing from `NAMES` would read as unrecognized when its payload is malformed.
#[test]
fn name_lists_hold_every_variant_and_match_the_design_document()
{
    assert_eq!(declared("EventData"), EventData::NAMES);
    assert_eq!(declared("ResponseData"), ResponseData::NAMES);

    assert_eq!(documented("| `event` | `string` | required |"), EventData::NAMES);
    let reasons = StopReason::ALL.map(|reason| serde_json::to_value(reason).unwrap());
    assert_eq!(documented("| `reason` | `string` | One of `\"breakpoint\"`"), reasons);
    let codes = NoticeCode::ALL.map(|code| code.to_string());
    assert_eq!(documented("- `code`: one of `\"source_stale\"`"), codes);
}
