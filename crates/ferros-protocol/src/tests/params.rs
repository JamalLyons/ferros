//! Structured request arguments (#664): accepted shapes and rejections.

use serde_json::{Value, json};

use super::golden;
use crate::breakpoint::{BreakpointLocation, HitCondition};
use crate::hex::HexAddress;
use crate::params::{
    AddressParam, AsyncBacktraceParams, BacktraceParams, BreakParams, BreakpointIdParams, DisassembleParams,
    ExpandValueParams, HandleParam, MemoryParams, PrintParams, ResumeParams, Show, TasksParams, decode,
};

fn object(value: &Value) -> &serde_json::Map<String, Value>
{
    value.as_object().expect("an object")
}

#[test]
fn break_params()
{
    golden(
        &BreakParams {
            file: Some("src/main.rs".into()),
            line: Some(42),
            ..BreakParams::default()
        },
        r#"{"file":"src/main.rs","line":42}"#,
    );
    golden(
        &BreakParams {
            address: Some(AddressParam(0x1000)),
            hit_condition: Some(HitCondition::Multiple { count: 3 }),
            condition: Some("i == 7".into()),
            log_message: Some("i={i}".into()),
            ..BreakParams::default()
        },
        r#"{"address":"0x1000","hit_condition":{"op":"multiple","count":3},"condition":"i == 7","log_message":"i={i}"}"#,
    );
    golden(
        &BreakParams {
            file: Some("main.rs".into()),
            line: Some(12),
            log_message: Some("{i} {it.qty}".into()),
            collect: true,
            collect_where: Some("it.qty == 0".into()),
            ..BreakParams::default()
        },
        r#"{"file":"main.rs","line":12,"log_message":"{i} {it.qty}","collect":true,"collect_where":"it.qty == 0"}"#,
    );
    let via_where: BreakParams = decode(object(
        &json!({"file": "main.rs", "line": 12, "log_message": "{i}", "collect": true, "where": "i == 5"}),
    ))
    .unwrap();
    assert!(via_where.collect);
    assert_eq!(via_where.collect_where.as_deref(), Some("i == 5"));
    let line: BreakParams = decode(object(&json!({"file": "main.rs", "line": 3}))).unwrap();
    assert_eq!(
        line.location(),
        Ok(BreakpointLocation::Line {
            file: "main.rs".into(),
            line: 3
        })
    );
    let function: BreakParams = decode(object(&json!({"function": "a::b"}))).unwrap();
    assert_eq!(
        function.location(),
        Ok(BreakpointLocation::Function { function: "a::b".into() })
    );
    let address: BreakParams = decode(object(&json!({"address": 4096}))).unwrap();
    assert_eq!(
        address.location(),
        Ok(BreakpointLocation::Address {
            address: HexAddress(0x1000)
        })
    );
}

#[test]
fn break_params_need_one_location()
{
    for (args, needle) in [
        (json!({}), "needs a location"),
        (json!({"file": "main.rs"}), "\"file\" needs \"line\""),
        (json!({"line": 3}), "\"line\" needs \"file\""),
        (json!({"function": "f", "address": 1}), "one location"),
        (json!({"file": "m.rs", "line": 1, "function": "f"}), "one location"),
    ] {
        let params: BreakParams = decode(object(&args)).unwrap();
        let error = params.location().unwrap_err();
        assert!(error.contains(needle), "{args}: {error}");
    }
}

#[test]
fn unknown_fields_and_wrong_types_are_rejected()
{
    for (error, needle) in [
        (
            decode::<BreakParams>(object(&json!({"fle": "x", "line": 1}))).unwrap_err(),
            "unknown field `fle`",
        ),
        (
            decode::<BreakParams>(object(&json!({"file": "x", "line": "1"}))).unwrap_err(),
            "invalid type",
        ),
        (
            decode::<BreakParams>(object(&json!({"file": "x", "line": -1}))).unwrap_err(),
            "invalid value",
        ),
        (
            decode::<MemoryParams>(object(&json!({"length": 4}))).unwrap_err(),
            "missing field `address`",
        ),
        (
            decode::<MemoryParams>(object(&json!({"address": "zz"}))).unwrap_err(),
            "invalid value",
        ),
        (
            decode::<MemoryParams>(object(&json!({"address": true}))).unwrap_err(),
            "invalid type",
        ),
        (
            decode::<BreakpointIdParams>(object(&json!({"ids": [1]}))).unwrap_err(),
            "unknown field `ids`",
        ),
        (
            decode::<BacktraceParams>(object(&json!({"thread": 1}))).unwrap_err(),
            "unknown field `thread`",
        ),
        (
            decode::<PrintParams>(object(&json!({"path": 1}))).unwrap_err(),
            "invalid type",
        ),
        (
            decode::<ExpandValueParams>(object(&json!({"handle": 1, "page": 2}))).unwrap_err(),
            "unknown field `page`",
        ),
        (
            decode::<AsyncBacktraceParams>(object(&json!({"task": 1}))).unwrap_err(),
            "unknown field `task`",
        ),
        (
            decode::<AsyncBacktraceParams>(object(&json!({}))).unwrap_err(),
            "missing field `task_id`",
        ),
    ] {
        assert!(error.contains(needle), "{error}");
    }
}

#[test]
fn other_params()
{
    golden(
        &MemoryParams {
            address: AddressParam(0x16fd_fe2a0),
            length: Some(32),
        },
        r#"{"address":"0x16fdfe2a0","length":32}"#,
    );
    let decimal: MemoryParams = decode(object(&json!({"address": "4_096"}))).unwrap();
    assert_eq!((decimal.address, decimal.length), (AddressParam(4096), None));
    golden(&BreakpointIdParams { id: 2 }, r#"{"id":2}"#);
    golden(
        &BacktraceParams {
            limit: Some(8),
            origin: None,
        },
        r#"{"limit":8}"#,
    );
    golden(
        &BacktraceParams {
            limit: None,
            origin: Some(crate::FrameOrigin::User),
        },
        r#"{"origin":"user"}"#,
    );
    golden(&BacktraceParams::default(), "{}");
    golden(
        &DisassembleParams {
            function: Some("app::parse".into()),
            count: Some(32),
            ..DisassembleParams::default()
        },
        r#"{"function":"app::parse","count":32}"#,
    );
    golden(&DisassembleParams::default(), "{}");
    assert!(decode::<DisassembleParams>(object(&json!({"length": 4}))).is_err());
    golden(&PrintParams { path: "v[2]".into() }, r#"{"path":"v[2]"}"#);
    let expression: PrintParams = decode(object(&json!({"expression": "point.x"}))).unwrap();
    assert_eq!(expression.path, "point.x");
    golden(
        &ExpandValueParams {
            handle: 4.into(),
            start: Some(2),
            count: None,
            stop: None,
        },
        r#"{"handle":4,"start":2}"#,
    );
    golden(
        &ExpandValueParams {
            handle: 4.into(),
            start: None,
            count: Some(8),
            stop: Some(3),
        },
        r#"{"handle":4,"count":8,"stop":3}"#,
    );
    let qualified: ExpandValueParams = decode(object(&json!({"handle": "7.1"}))).unwrap();
    assert_eq!(
        qualified.handle,
        HandleParam {
            stop: Some(7),
            handle: 1
        }
    );
    assert_eq!(serde_json::to_string(&qualified.handle).unwrap(), r#""7.1""#);
    let text: ExpandValueParams = decode(object(&json!({"handle": "4"}))).unwrap();
    assert_eq!(text.handle, HandleParam::from(4));
    assert!(decode::<ExpandValueParams>(object(&json!({"handle": "7."}))).is_err());
    assert!(decode::<ExpandValueParams>(object(&json!({"handle": -1}))).is_err());
    let resume: ResumeParams = decode(object(&json!({"show": ["locals", "bt:4"], "view": "agent"}))).unwrap();
    assert_eq!(resume.view, Some(crate::agent::StopView::Agent));
    assert!(decode::<ResumeParams>(object(&json!({"view": "compact"}))).is_err());
    assert_eq!(Show::parse("operands,bt:4").unwrap().bt, Some(4));
    assert!(Show::parse("bt:x").is_err());
    golden(&AsyncBacktraceParams { task_id: 7 }, r#"{"task_id":7}"#);
    golden(&TasksParams { chains: true }, r#"{"chains":true}"#);
    let aliased: AsyncBacktraceParams = decode(object(&json!({"id": 9}))).unwrap();
    assert_eq!(aliased, AsyncBacktraceParams { task_id: 9 });
}
