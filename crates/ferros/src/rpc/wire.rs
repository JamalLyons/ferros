//! The two line framings of the request loop: contract v1 JSON lines and JSON-RPC 2.0.
//!
//! Both read one JSON object per input line ([`Framing::parse`]) into an [`Incoming`]
//! request and write one JSON object per output line. Only the envelopes differ; the
//! payloads are the same `ferros-protocol` types.
//!
//! | | JSON lines (`--json`) | JSON-RPC (`ferros rpc`) |
//! |---|---|---|
//! | request | `{"version":1,"id":7,"command":"break","args":"main.rs:10"}` | `{"jsonrpc":"2.0","id":7,"method":"break","params":{"args":"main.rs:10"}}` |
//! | response | `{"version":1,"kind":"response","id":7,"command":"break","type":...,"data":...}` | `{"jsonrpc":"2.0","id":7,"result":{"version":1,"type":...,"data":...}}` |
//! | error | `{"version":1,"kind":"error","id":7,"command":"break","error":{...}}` | `{"jsonrpc":"2.0","id":7,"error":{"code":-32010,"message":...,"data":{"version":1,"code":"source_lookup","detail":null}}}` |
//! | event | `{"version":1,"kind":"event","event":"stopped","data":{...}}` | `{"jsonrpc":"2.0","method":"event/stopped","params":{"version":1,...}}` |
//!
//! Arguments are the CLI argument string: `args` (a string, or an object with an `args`
//! string) in JSON lines; `params` as `{"args": "..."}` or `["..."]` in JSON-RPC. Any other
//! object is a command's structured arguments ([`Args::Structured`]), decoded by the command
//! into the shapes of [`ferros_protocol::params`]. A JSON-RPC request without an `id` is a
//! notification: it runs, and nothing is written for it.

use std::io::Write as _;

use ferros_protocol::{
    ErrorCode, ErrorEnvelope, ErrorObject, Event, EventData, Message, PROTOCOL_VERSION, Request, RequestArgs, RequestId,
    Response, ResponseData,
};
use serde::Serialize;
use serde_json::{Map, Value};

/// How requests and replies are framed on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing
{
    /// Contract v1 JSON lines (`launch --json` / `attach --json` without a script).
    Lines,
    /// JSON-RPC 2.0, one object per line (`ferros rpc`).
    JsonRpc,
}

/// One parsed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming
{
    /// The id to echo; `None` when the request had none (or a JSON-RPC `null` id).
    pub id: Option<RequestId>,
    /// A JSON-RPC notification: run it, but write no response or error.
    pub notification: bool,
    /// The command name or alias.
    pub command: String,
    /// The arguments.
    pub args: Args,
}

/// A request's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Args
{
    /// In the CLI's syntax (absent, `{}`, `{"args": "..."}`, a string or `["..."]`).
    Text(String),
    /// Any other object: named fields the command decodes
    /// ([`ferros_protocol::params`]), or rejects when it takes none.
    Structured(Map<String, Value>),
}

impl From<&str> for Args
{
    fn from(text: &str) -> Self
    {
        Self::Text(text.to_owned())
    }
}

/// A line that is not a valid request: the id to answer with (when it could be read) and
/// the error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected
{
    /// The request's id, if it could be read.
    pub id: Option<RequestId>,
    /// A JSON-RPC 2.0 notification with a bad `method` or `params`: nothing is written for it.
    /// A line too broken to tell is answered with `id: null`.
    pub notification: bool,
    /// Why the line was rejected.
    pub error: ErrorObject,
}

impl Rejected
{
    fn new(id: Option<RequestId>, code: ErrorCode, message: impl Into<String>) -> Self
    {
        Self {
            id,
            notification: false,
            error: ErrorObject::new(code, message),
        }
    }
}

impl Framing
{
    /// Parse one input line (not blank).
    ///
    /// # Errors
    ///
    /// `parse_error` for text that is not JSON, `invalid_request` for JSON that is not a
    /// request of this framing, `unsupported_version` for a JSON-lines `version` other than
    /// 1, `invalid_argument` for a `params` array that is not one argument string. An
    /// arguments object other than `{}` or `{"args": "..."}` is passed on as
    /// [`Args::Structured`] for the command to decode. In JSON lines, `args` that is neither a string nor an object (`"args": 123`)
    /// does not match the request schema and is `invalid_request`.
    pub fn parse(self, line: &str) -> Result<Incoming, Rejected>
    {
        let value: Value =
            serde_json::from_str(line).map_err(|error| Rejected::new(None, ErrorCode::ParseError, error.to_string()))?;
        match self {
            Self::Lines => parse_lines(value),
            Self::JsonRpc => parse_rpc(value),
        }
    }

    /// The line answering a request with `data`; `None` for a JSON-RPC notification.
    #[must_use]
    pub fn response(self, request: &Incoming, command: &str, data: ResponseData) -> Option<String>
    {
        match self {
            Self::Lines => Some(Message::from(Response::new(request.id.clone(), command, data)).to_line()),
            Self::JsonRpc if request.notification => None,
            Self::JsonRpc => {
                let mut out = Vec::with_capacity(LINE_CAPACITY);
                out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
                write_json(&mut out, &request.id);
                out.extend_from_slice(br#","result":"#);
                write_versioned(&mut out, &data);
                out.push(b'}');
                Some(into_line(out))
            }
        }
    }

    /// The line reporting `error` for the request with `id` (naming `command` when it is
    /// known); `None` for a JSON-RPC notification.
    #[must_use]
    pub fn error(
        self,
        id: Option<&RequestId>,
        notification: bool,
        command: Option<&str>,
        error: ErrorObject,
    ) -> Option<String>
    {
        match self {
            Self::Lines => Some(Message::from(ErrorEnvelope::new(id.cloned(), command.map(str::to_owned), error)).to_line()),
            Self::JsonRpc if notification => None,
            Self::JsonRpc => {
                let data = RpcErrorData {
                    version: PROTOCOL_VERSION,
                    code: &error.code,
                    detail: &error.detail,
                };
                let object = RpcError {
                    code: error.code.json_rpc_code(),
                    message: &error.message,
                    data,
                };
                let mut out = Vec::with_capacity(LINE_CAPACITY);
                out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
                write_json(&mut out, &id);
                out.extend_from_slice(br#","error":"#);
                write_json(&mut out, &object);
                out.push(b'}');
                Some(into_line(out))
            }
        }
    }

    /// The line announcing `event`.
    #[must_use]
    pub fn event(self, event: EventData) -> String
    {
        match self {
            Self::Lines => Message::from(Event::new(event)).to_line(),
            Self::JsonRpc => rpc_event(&event),
        }
    }
}

#[derive(Serialize)]
struct RpcError<'a>
{
    code: i32,
    message: &'a str,
    data: RpcErrorData<'a>,
}

#[derive(Serialize)]
struct RpcErrorData<'a>
{
    version: u32,
    code: &'a ErrorCode,
    detail: &'a Option<Box<ferros_protocol::ErrorDetail>>,
}

/// Starting capacity of one JSON-RPC output line: most replies and events fit, so the
/// line is built in a single allocation.
const LINE_CAPACITY: usize = 256;

/// Append `value` as compact JSON to `out`.
fn write_json(out: &mut Vec<u8>, value: &impl Serialize)
{
    serde_json::to_writer(&mut *out, value).expect("protocol values always serialize");
}

/// Room for `"version":N,` on the stack.
const FIELD_SPACE: usize = 32;

/// Append `value` as compact JSON to `out`, with `"version":1` as its first field when it
/// is an object (`{}` becomes `{"version":1}`); any other JSON value is appended as is.
fn write_versioned(out: &mut Vec<u8>, value: &impl Serialize)
{
    let start = out.len();
    write_json(out, value);
    if out.get(start) != Some(&b'{') {
        return;
    }
    // `"version":1` and, unless the object is `{}`, the comma before its first field;
    // formatted on the stack so the line stays one allocation.
    let separator = if out.len() == start + 2 { "" } else { "," };
    let mut field = [0_u8; FIELD_SPACE];
    let mut cursor = &mut field[..];
    write!(cursor, r#""version":{PROTOCOL_VERSION}{separator}"#).expect("the version field fits in 32 bytes");
    let written = FIELD_SPACE - cursor.len();
    let after_brace = start + 1;
    out.splice(after_brace..after_brace, field[..written].iter().copied());
}

/// The finished line. `serde_json` writes only UTF-8, as do the literal fragments.
fn into_line(out: Vec<u8>) -> String
{
    String::from_utf8(out).expect("JSON output is UTF-8")
}

/// The JSON-RPC line announcing `event`, built in one buffer.
fn rpc_event(event: &EventData) -> String
{
    fn line(name: &str, params: &impl Serialize) -> String
    {
        let mut out = Vec::with_capacity(LINE_CAPACITY);
        out.extend_from_slice(br#"{"jsonrpc":"2.0","method":"event/"#);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(br#"","params":"#);
        write_versioned(&mut out, params);
        out.push(b'}');
        into_line(out)
    }
    match event {
        EventData::Launched(started) => line("launched", started),
        EventData::Attached(started) => line("attached", started),
        EventData::Stopped(stop) => line("stopped", stop),
        EventData::Continued(continued) => line("continued", continued),
        EventData::Exited(exited) => line("exited", exited),
        EventData::Output(output) => line("output", output),
        EventData::OutputDropped(dropped) => line("output_dropped", dropped),
        EventData::Breakpoint(breakpoint) => line("breakpoint", breakpoint),
        EventData::Log(log) => line("log", log),
        EventData::LogReport(report) => line("log_report", report),
        // `EventData` is `#[non_exhaustive]`; an event this build has no arm for is split
        // from its serde form (`{"event": name, "data": payload}`).
        _ => {
            let value = serde_json::to_value(event).expect("protocol values always serialize");
            let name = value.get("event").and_then(Value::as_str).unwrap_or("unknown");
            let empty = Value::Object(Map::new());
            line(name, value.get("data").unwrap_or(&empty))
        }
    }
}

/// The `id` of a request object, when it is a valid id.
fn request_id(object: &Map<String, Value>) -> Option<RequestId>
{
    object.get("id").and_then(|id| serde_json::from_value(id.clone()).ok())
}

fn parse_lines(value: Value) -> Result<Incoming, Rejected>
{
    let Value::Object(object) = value else {
        return Err(Rejected::new(
            None,
            ErrorCode::InvalidRequest,
            "a request must be a JSON object",
        ));
    };
    let id = request_id(&object);
    let request: Request = serde_json::from_value(Value::Object(object))
        .map_err(|error| Rejected::new(id.clone(), ErrorCode::InvalidRequest, error.to_string()))?;
    request.check_version().map_err(|error| Rejected {
        id: id.clone(),
        notification: false,
        error,
    })?;
    let args = match request.args {
        None => Args::Text(String::new()),
        Some(RequestArgs::Text(text)) => Args::Text(text),
        Some(RequestArgs::Structured(map)) => args_object(map),
    };
    Ok(Incoming {
        id: request.id,
        notification: false,
        command: request.command,
        args,
    })
}

fn parse_rpc(value: Value) -> Result<Incoming, Rejected>
{
    let Value::Object(object) = value else {
        return Err(Rejected::new(
            None,
            ErrorCode::InvalidRequest,
            "a request must be a JSON object",
        ));
    };
    // A request without "id" is a notification; "id": null is a request answered with a
    // null id. Any other id must be a number or a string.
    let (id, notification) = match object.get("id") {
        None => (None, true),
        Some(Value::Null) => (None, false),
        Some(_) => match request_id(&object) {
            Some(id) => (Some(id), false),
            None => {
                return Err(Rejected::new(
                    None,
                    ErrorCode::InvalidRequest,
                    "\"id\" must be an unsigned integer, a string or null",
                ));
            }
        },
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(Rejected::new(id, ErrorCode::InvalidRequest, "\"jsonrpc\" must be \"2.0\""));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        // With "jsonrpc": "2.0" checked, a missing "id" is a notification: stay silent.
        return Err(Rejected {
            notification,
            ..Rejected::new(id, ErrorCode::InvalidRequest, "\"method\" must be a string")
        });
    };
    let args = match object.get("params") {
        None | Some(Value::Null) => Ok(Args::Text(String::new())),
        Some(Value::Object(map)) => Ok(args_object(map.clone())),
        Some(Value::Array(items)) => match items.as_slice() {
            [] => Ok(Args::Text(String::new())),
            [Value::String(text)] => Ok(Args::Text(text.clone())),
            _ => Err("\"params\" must be [] or one string".to_owned()),
        },
        Some(_) => Err("\"params\" must be an object or an array".to_owned()),
    };
    match args {
        Ok(args) => Ok(Incoming {
            id,
            notification,
            command: method.to_owned(),
            args,
        }),
        // A notification's error is not reported either, but the request is not run.
        Err(message) => Err(Rejected {
            notification,
            ..Rejected::new(id, ErrorCode::InvalidArgument, message)
        }),
    }
}

/// The arguments of an `args`/`params` object: nothing for `{}`, its string for
/// `{"args": "..."}`, otherwise the object as structured arguments.
fn args_object(mut map: Map<String, Value>) -> Args
{
    match (map.get("args"), map.len()) {
        (None, 0) => Args::Text(String::new()),
        (Some(Value::String(_)), 1) => match map.remove("args") {
            Some(Value::String(text)) => Args::Text(text),
            _ => unreachable!("checked above"),
        },
        _ => Args::Structured(map),
    }
}

/// Fuzz check (`just fuzz rpc_line`, and the corpus replay test): parse `data` in both
/// framings and panic if a rejection's error line is not JSON, or an accepted request,
/// written back in its framing, does not parse to the same request.
#[cfg(any(test, fuzzing))]
pub fn check_line(data: &[u8])
{
    let Ok(line) = std::str::from_utf8(data) else {
        return;
    };
    for framing in [Framing::Lines, Framing::JsonRpc] {
        match framing.parse(line) {
            Ok(request) => {
                let args = match &request.args {
                    Args::Text(text) => Value::String(text.clone()),
                    Args::Structured(map) => Value::Object(map.clone()),
                };
                let written = match framing {
                    Framing::Lines => serde_json::json!({
                        "version": PROTOCOL_VERSION,
                        "id": request.id,
                        "command": request.command,
                        "args": args,
                    }),
                    Framing::JsonRpc => {
                        let params = match args {
                            Value::String(text) => serde_json::json!([text]),
                            object => object,
                        };
                        let mut object = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": request.command,
                            "params": params,
                        });
                        if !request.notification {
                            object["id"] = serde_json::json!(request.id);
                        }
                        object
                    }
                };
                assert_eq!(
                    framing.parse(&written.to_string()).as_ref(),
                    Ok(&request),
                    "{framing:?} {written}"
                );
            }
            Err(rejected) => {
                if let Some(error) = framing.error(rejected.id.as_ref(), rejected.notification, None, rejected.error) {
                    serde_json::from_str::<Value>(&error).expect("an error line is JSON");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests
{
    use ferros_protocol::payloads::{OutputDropped, Quit, QuitAction};

    use super::*;

    fn incoming(id: Option<RequestId>, command: &str, args: &str) -> Incoming
    {
        Incoming {
            id,
            notification: false,
            command: command.to_owned(),
            args: Args::from(args),
        }
    }

    fn structured(id: u64, command: &str, args: Value) -> Incoming
    {
        let Value::Object(map) = args else { panic!("an object") };
        Incoming {
            id: Some(RequestId::Number(id)),
            notification: false,
            command: command.to_owned(),
            args: Args::Structured(map),
        }
    }

    #[test]
    fn lines_requests_take_string_or_object_arguments()
    {
        let framing = Framing::Lines;
        assert_eq!(
            framing.parse(r#"{"version":1,"id":7,"command":"break","args":"main.rs:10"}"#),
            Ok(incoming(Some(RequestId::Number(7)), "break", "main.rs:10"))
        );
        assert_eq!(
            framing.parse(r#"{"id":"a","command":"b","args":{"args":"tick"}}"#),
            Ok(incoming(Some(RequestId::from("a")), "b", "tick"))
        );
        assert_eq!(framing.parse(r#"{"command":"status"}"#), Ok(incoming(None, "status", "")));
        assert_eq!(
            framing.parse(r#"{"id":8,"command":"expand_value","args":{"handle":4,"start":1,"count":2}}"#),
            Ok(structured(
                8,
                "expand_value",
                serde_json::json!({"handle": 4, "start": 1, "count": 2})
            ))
        );
        assert_eq!(
            framing.parse(r#"{"id":9,"command":"break","args":{"file":"main.rs","line":3}}"#),
            Ok(structured(9, "break", serde_json::json!({"file": "main.rs", "line": 3})))
        );
        // An `args` field beside others, or not a string, is structured too: the command
        // rejects it.
        assert_eq!(
            framing.parse(r#"{"id":10,"command":"memory","args":{"args":"0x10","length":4}}"#),
            Ok(structured(10, "memory", serde_json::json!({"args": "0x10", "length": 4})))
        );
    }

    #[test]
    fn lines_rejections_keep_the_id_when_it_was_readable()
    {
        let framing = Framing::Lines;
        let parse_error = framing.parse("{not json").expect_err("not JSON");
        assert_eq!((parse_error.id, parse_error.error.code), (None, ErrorCode::ParseError));
        let missing = framing.parse(r#"{"id":3}"#).expect_err("no command");
        assert_eq!(
            (missing.id, missing.error.code),
            (Some(RequestId::Number(3)), ErrorCode::InvalidRequest)
        );
        let version = framing.parse(r#"{"version":2,"id":4,"command":"status"}"#).expect_err("v2");
        assert_eq!(
            (version.id, version.error.code),
            (Some(RequestId::Number(4)), ErrorCode::UnsupportedVersion)
        );
        let array = framing.parse("[1]").expect_err("array");
        assert_eq!(array.error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn rpc_requests_notifications_and_params()
    {
        let framing = Framing::JsonRpc;
        assert_eq!(
            framing.parse(r#"{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"main.rs:10"}}"#),
            Ok(incoming(Some(RequestId::Number(1)), "break", "main.rs:10"))
        );
        assert_eq!(
            framing.parse(r#"{"jsonrpc":"2.0","id":"x","method":"bt","params":["2"]}"#),
            Ok(incoming(Some(RequestId::from("x")), "bt", "2"))
        );
        assert_eq!(
            framing.parse(r#"{"jsonrpc":"2.0","id":null,"method":"status"}"#),
            Ok(incoming(None, "status", ""))
        );
        assert_eq!(
            framing.parse(r#"{"jsonrpc":"2.0","id":2,"method":"x","params":{"address":"0x10","length":3}}"#),
            Ok(structured(2, "x", serde_json::json!({"address": "0x10", "length": 3})))
        );
        let notification = framing
            .parse(r#"{"jsonrpc":"2.0","method":"interrupt"}"#)
            .expect("notification");
        assert!(notification.notification);
        assert_eq!(notification.command, "interrupt");
    }

    #[test]
    fn rpc_rejections()
    {
        let framing = Framing::JsonRpc;
        let parse_error = framing.parse(r#"{"jsonrpc":"2.0","#).expect_err("truncated");
        assert_eq!((parse_error.id, parse_error.error.code), (None, ErrorCode::ParseError));
        let version = framing
            .parse(r#"{"jsonrpc":"1.0","id":2,"method":"status"}"#)
            .expect_err("1.0");
        assert_eq!(
            (version.id, version.error.code),
            (Some(RequestId::Number(2)), ErrorCode::InvalidRequest)
        );
        let method = framing.parse(r#"{"jsonrpc":"2.0","id":3}"#).expect_err("no method");
        assert_eq!(method.error.code, ErrorCode::InvalidRequest);
        let id = framing
            .parse(r#"{"jsonrpc":"2.0","id":1.5,"method":"status"}"#)
            .expect_err("float id");
        assert_eq!((id.id, id.error.code), (None, ErrorCode::InvalidRequest));
        let params = framing
            .parse(r#"{"jsonrpc":"2.0","id":4,"method":"break","params":7}"#)
            .expect_err("params");
        assert_eq!(params.error.code, ErrorCode::InvalidArgument);
        assert!(!params.notification);
        let silent = framing
            .parse(r#"{"jsonrpc":"2.0","method":"break","params":7}"#)
            .expect_err("params");
        assert!(silent.notification, "a notification with bad params is not answered");
        let unclear = framing.parse(r#"{"method":"break"}"#).expect_err("no jsonrpc");
        assert!(!unclear.notification, "an invalid request without id is answered");
    }

    #[test]
    fn rpc_replies_and_events_have_the_documented_shape()
    {
        let framing = Framing::JsonRpc;
        let request = incoming(Some(RequestId::Number(9)), "quit", "");
        let quit = ResponseData::Quit(Quit {
            action: QuitAction::None,
            pid: None,
        });
        assert_eq!(
            framing.response(&request, "quit", quit.clone()).as_deref(),
            Some(r#"{"jsonrpc":"2.0","id":9,"result":{"version":1,"type":"quit","data":{"action":"none","pid":null}}}"#)
        );
        let notification = Incoming {
            notification: true,
            ..request
        };
        assert_eq!(framing.response(&notification, "quit", quit), None);
        assert_eq!(
            framing
                .error(None, false, None, ErrorObject::new(ErrorCode::ParseError, "expected value"))
                .as_deref(),
            Some(
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"expected value","data":{"version":1,"code":"parse_error","detail":{"remedy":"Send one complete JSON object per line."}}}}"#
            )
        );
        assert_eq!(
            framing.event(EventData::OutputDropped(OutputDropped { bytes: 3 })),
            r#"{"jsonrpc":"2.0","method":"event/output_dropped","params":{"version":1,"bytes":3}}"#
        );
    }

    #[test]
    fn lines_replies_are_contract_v1_envelopes()
    {
        let framing = Framing::Lines;
        let request = incoming(Some(RequestId::from("q")), "q", "");
        let quit = ResponseData::Quit(Quit {
            action: QuitAction::None,
            pid: None,
        });
        assert_eq!(
            framing.response(&request, "quit", quit).as_deref(),
            Some(
                r#"{"version":1,"kind":"response","id":"q","command":"quit","type":"quit","data":{"action":"none","pid":null}}"#
            )
        );
        assert_eq!(
            framing
                .error(
                    Some(&RequestId::Number(1)),
                    false,
                    Some("delete"),
                    ErrorObject::new(ErrorCode::BreakpointNotFound, "no breakpoint 9")
                )
                .as_deref(),
            Some(
                r#"{"version":1,"kind":"error","id":1,"command":"delete","error":{"code":"breakpoint_not_found","message":"no breakpoint 9","detail":{"remedy":"Run `breakpoints` to list the breakpoint ids."}}}"#
            )
        );
    }

    /// Every input in `fuzz/corpus/rpc_line` (checked in; `just fuzz rpc_line` adds to it)
    /// passes the fuzz check on stable.
    #[test]
    fn replays_the_fuzz_corpus()
    {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/rpc_line");
        let mut inputs = 0;
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
            let path = entry.unwrap().path();
            check_line(&std::fs::read(&path).unwrap());
            inputs += 1;
        }
        assert!(inputs > 0, "{} is empty", dir.display());
    }
}

/// The one-buffer JSON-RPC lines are byte-for-byte the lines the earlier `format!` framing
/// wrote (#994).
#[cfg(test)]
mod golden
{
    use ferros_protocol::payloads::{Continued, Exited, Output, OutputDropped, Quit, QuitAction};

    use super::*;

    /// The earlier `versioned`: `json` re-sliced into a new `String`.
    fn versioned_before(object: &str) -> String
    {
        match object.strip_prefix('{') {
            Some("}") => format!(r#"{{"version":{PROTOCOL_VERSION}}}"#),
            Some(rest) => format!(r#"{{"version":{PROTOCOL_VERSION},{rest}"#),
            None => object.to_owned(),
        }
    }

    fn versioned_now(value: &Value) -> String
    {
        let mut out = Vec::new();
        write_versioned(&mut out, value);
        into_line(out)
    }

    #[test]
    fn write_versioned_matches_the_string_splice_for_every_json_shape()
    {
        const SHAPES: &[&str] = &[
            "{}",
            r#"{"a":1}"#,
            r#"{"a":{"b":[]},"c":"{}"}"#,
            "{\"text\":\"é \u{1f980} \\\"quoted\\\" \\n\"}",
            r#"[1,{"a":2}]"#,
            "\"{\"",
            "null",
            "7",
        ];
        for &text in SHAPES {
            let value: Value = serde_json::from_str(text).unwrap();
            assert_eq!(serde_json::to_string(&value).unwrap(), text, "canonical input");
            assert_eq!(versioned_now(&value), versioned_before(text), "{text}");
        }
    }

    #[test]
    fn rpc_lines_are_unchanged()
    {
        let framing = Framing::JsonRpc;
        let request = Incoming {
            id: Some(RequestId::from("a\"b")),
            notification: false,
            command: "quit".to_owned(),
            args: Args::from(""),
        };
        let quit = ResponseData::Quit(Quit {
            action: QuitAction::Killed,
            pid: Some(42),
        });
        assert_eq!(
            framing.response(&request, "quit", quit).as_deref(),
            Some(
                r#"{"jsonrpc":"2.0","id":"a\"b","result":{"version":1,"type":"quit","data":{"action":"killed","pid":42}}}"#
            )
        );
        let error: ErrorObject = serde_json::from_value(serde_json::json!({
            "code": "not_running",
            "message": "not running",
            "detail": {"pid": 7, "thread_id": 2},
        }))
        .unwrap();
        assert_eq!(
            framing.error(Some(&RequestId::Number(3)), false, Some("c"), error).as_deref(),
            Some(
                r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32004,"message":"not running","data":{"version":1,"code":"not_running","detail":{"pid":7,"thread_id":2}}}}"#
            )
        );
        let events = vec![
            (
                EventData::Continued(Continued {
                    all_threads: false,
                    thread_id: Some(5),
                }),
                r#"{"jsonrpc":"2.0","method":"event/continued","params":{"version":1,"all_threads":false,"thread_id":5}}"#,
            ),
            (
                EventData::Exited(
                    serde_json::from_value::<Exited>(
                        serde_json::json!({"reason": "exited", "exit_code": 0, "signal": null}),
                    )
                    .unwrap(),
                ),
                r#"{"jsonrpc":"2.0","method":"event/exited","params":{"version":1,"reason":"exited","exit_code":0,"signal":null}}"#,
            ),
            (
                EventData::Output(
                    serde_json::from_value::<Output>(serde_json::json!({"stream": "stdout", "text": "hi\n\u{1f980}"}))
                        .unwrap(),
                ),
                "{\"jsonrpc\":\"2.0\",\"method\":\"event/output\",\"params\":{\"version\":1,\"stream\":\"stdout\",\"text\":\
                 \"hi\\n\u{1f980}\"}}",
            ),
            (
                EventData::OutputDropped(OutputDropped { bytes: 0 }),
                r#"{"jsonrpc":"2.0","method":"event/output_dropped","params":{"version":1,"bytes":0}}"#,
            ),
        ];
        for (event, line) in events {
            assert_eq!(framing.event(event), line);
        }
    }
}
