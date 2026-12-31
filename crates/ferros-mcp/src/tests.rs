//! Protocol tests that start no debugger: the end-to-end test that debugs a fixture is
//! `crates/ferros-tests/tests/native/mcp.rs`.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::server::Server;
use crate::tools::Tools;

fn server() -> Server
{
    Server::new(Tools::new(PathBuf::from("/nonexistent/ferros")))
}

fn call(server: &mut Server, name: &str, arguments: &Value) -> Value
{
    let reply = server
        .handle(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}),
        )
        .expect("a reply");
    reply["result"].clone()
}

#[test]
fn initialize_echoes_a_known_version_and_offers_tools()
{
    let mut server = server();
    let reply = server
        .handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}))
        .expect("reply");
    assert_eq!(reply["id"], 0);
    assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(reply["result"]["serverInfo"]["name"], "ferros-mcp");
    assert!(reply["result"]["capabilities"]["tools"].is_object());

    let reply = server
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}))
        .expect("reply");
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn notifications_get_no_reply()
{
    let mut server = server();
    assert_eq!(
        server.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
        None
    );
}

#[test]
fn unknown_methods_and_tools_are_errors()
{
    let mut server = server();
    let reply = server
        .handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "resources/list"}))
        .expect("reply");
    assert_eq!(reply["error"]["code"], -32601);
    let reply = server
        .handle(&json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "nope"}}))
        .expect("reply");
    assert_eq!(reply["error"]["code"], -32602);
    assert_eq!(
        server
            .handle(&json!({"jsonrpc": "2.0", "id": 6, "method": "ping"}))
            .expect("reply")["result"],
        json!({})
    );
}

/// The tools issue #1069 names.
const CORE_TOOLS: &[&str] = &[
    "launch",
    "attach",
    "break",
    "continue",
    "step_over",
    "step_into",
    "step_out",
    "backtrace",
    "locals",
    "tasks",
    "print",
    "expand_value",
    "query",
    "quit",
];

const BREAK_KEYS: &[&str] = &["location", "condition", "log_message", "collect", "where"];

#[test]
fn every_listed_tool_has_a_name_description_and_object_schema()
{
    let list = crate::tools::list();
    let tools = list["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
    for expected in CORE_TOOLS {
        assert!(names.contains(expected), "missing tool {expected}: {names:?}");
    }
    for tool in tools {
        assert!(tool["description"].as_str().is_some_and(|text| !text.is_empty()), "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }
    let break_tool = tools.iter().find(|t| t["name"] == "break").expect("break tool");
    let props = break_tool["inputSchema"]["properties"].as_object().expect("break properties");
    for key in BREAK_KEYS {
        assert!(props.contains_key(*key), "break tool schema missing `{key}`: {break_tool}");
    }
}

#[test]
fn every_listed_tool_is_callable()
{
    let mut server = server();
    for tool in crate::tools::list()["tools"].as_array().expect("tools") {
        let name = tool["name"].as_str().expect("name");
        let result = call(&mut server, name, &json!({}));
        assert!(result["content"][0]["text"].is_string(), "{name}: {result}");
    }
}

#[test]
fn query_validates_arguments()
{
    let mut server = server();
    let missing = call(&mut server, "query", &json!({}));
    assert_eq!(missing["isError"], true);
    assert!(
        missing["structuredContent"]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("`query` is required")),
        "{missing}"
    );

    let bad_start = call(&mut server, "query", &json!({"query": "m", "start": -1}));
    assert_eq!(bad_start["isError"], true);
    assert!(
        bad_start["structuredContent"]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("start")),
        "{bad_start}"
    );
}

#[test]
fn tools_without_a_session_say_to_launch_first()
{
    let mut server = server();
    let result = call(&mut server, "locals", &json!({}));
    assert_eq!(result["isError"], true);
    let message = result["structuredContent"]["error"]["message"].as_str().expect("message");
    assert!(message.contains("launch"), "{message}");
}

#[test]
fn expand_value_validates_arguments()
{
    let mut server = server();
    let missing = call(&mut server, "expand_value", &json!({}));
    assert_eq!(missing["isError"], true);
    assert!(
        missing["structuredContent"]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("handle")),
        "{missing}"
    );

    let bad_start = call(&mut server, "expand_value", &json!({"handle": 1, "start": -1}));
    assert_eq!(bad_start["isError"], true);
    assert!(
        bad_start["structuredContent"]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("start")),
        "{bad_start}"
    );

    let bad_count = call(&mut server, "expand_value", &json!({"handle": 1, "count": "ten"}));
    assert_eq!(bad_count["isError"], true);
    assert!(
        bad_count["structuredContent"]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("count")),
        "{bad_count}"
    );

    // Null optional arguments are accepted and reach the session check.
    let no_session = call(
        &mut server,
        "expand_value",
        &json!({"handle": 1, "start": null, "count": null}),
    );
    assert_eq!(no_session["isError"], true);
    assert!(
        no_session["structuredContent"]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("launch")),
        "{no_session}"
    );
}

#[test]
fn launch_reports_a_missing_ferros_binary()
{
    let mut server = server();
    let result = call(&mut server, "launch", &json!({"program": "/bin/true"}));
    assert_eq!(result["isError"], true);
    let message = result["structuredContent"]["error"]["message"].as_str().expect("message");
    assert!(message.contains("/nonexistent/ferros"), "{message}");
}

#[test]
fn serve_answers_a_malformed_line_with_a_parse_error()
{
    let mut server = server();
    let mut out = Vec::new();
    server
        .serve(
            &b"{not json\n\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n"[..],
            &mut out,
        )
        .expect("serve");
    let lines: Vec<Value> = String::from_utf8(out)
        .expect("utf8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("json"))
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        (lines[0]["id"].clone(), lines[0]["error"]["code"].clone()),
        (Value::Null, json!(-32700))
    );
    assert_eq!(lines[1]["id"], 2);
}

#[test]
fn error_and_no_session_text_are_compact_single_line_json()
{
    let mut server = server();
    let error = call(&mut server, "locals", &json!({}));
    let text = error["content"][0]["text"].as_str().expect("text");
    assert!(!text.contains('\n'), "expected compact single-line JSON: {text}");
    assert!(
        text.starts_with(r#"{"error":{"code":"mcp","message":"#),
        "expected code before message: {text}"
    );
    assert_eq!(serde_json::from_str::<Value>(text).expect("json"), error["structuredContent"]);

    let quit = call(&mut server, "quit", &json!({}));
    let text = quit["content"][0]["text"].as_str().expect("text");
    assert_eq!(text, r#"{"state":"no_session"}"#);
    assert_eq!(serde_json::from_str::<Value>(text).expect("json"), quit["structuredContent"]);
}

#[test]
fn child_results_and_events_keep_compact_json_in_child_key_order()
{
    use std::fs;
    use std::process::Command;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup
    {
        fn drop(&mut self)
        {
            let _ = fs::remove_file(&self.0);
        }
    }

    let unique = format!("ferros-mcp-fake-rpc-{}", std::process::id());
    let script_path = std::env::temp_dir().join(unique);
    let script = r#"#!/bin/sh
printf '%s\n' '{"jsonrpc":"2.0","method":"event/launched","params":{"version":1,"pid":42,"program":"/bin/true","notices":[{"code":"unverified_compiler","message":"p"}]}}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"locals"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"version":1,"type":"locals","data":{"frame_index":0,"variables":[{"name":"counter","type_name":"u64","value":"1","available":true,"address":"0x100"}],"notices":[{"code":"no_variable_info","message":"v"}]}}}'
      ;;
    *'"method":"continue"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"version":1,"type":"status","data":{"state":"running"}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"event/stopped","params":{"version":1,"reason":"breakpoint","thread_id":7,"location":{"file":"main.rs","line":10},"notices":[{"code":"source_stale","message":"s"}]}}'
      ;;
    *'"method":"print"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32010,"message":"not found","data":{"version":1,"code":"variable_not_found","detail":{"remedy":"check name","variable":"missing"}}}}'
      ;;
    *'"method":"quit"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"event/output","params":{"version":1,"stream":"stdout","text":"done\n"}}'
      printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{"version":1,"type":"quit","data":{"action":"killed","pid":42}}}'
      exit 0
      ;;
  esac
done
"#;
    fs::write(&script_path, script).expect("write fake ferros script");
    let status = Command::new("chmod")
        .arg("+x")
        .arg(&script_path)
        .status()
        .expect("chmod fake ferros script");
    assert!(status.success(), "chmod failed: {status}");

    let _cleanup = Cleanup(script_path.clone());

    let mut server = Server::new(Tools::new(script_path));

    // launch: compact, child key order ("pid" before "program", "version" stripped), with the
    // child's notices, as every reply below.
    let launched = call(&mut server, "launch", &json!({"program": "/bin/true"}));
    assert_eq!(launched["isError"], false, "{launched}");
    let text = launched["content"][0]["text"].as_str().expect("text");
    assert!(!text.contains('\n'), "launch text not single-line: {text}");
    assert!(
        text.starts_with(r#"{"launched":{"pid":42,"program":"/bin/true","notices":[{"code":"unverified_compiler","message":"p"}]},"state":"stopped","next":"#),
        "launch text order mismatch: {text}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("json"),
        launched["structuredContent"]
    );

    // locals: compact, "type" before "data", "frame_index" before "variables", "name" before "address".
    let locals = call(&mut server, "locals", &json!({}));
    assert_eq!(locals["isError"], false, "{locals}");
    let text = locals["content"][0]["text"].as_str().expect("text");
    assert!(!text.contains('\n'), "locals text not single-line: {text}");
    assert_eq!(
        text,
        r#"{"type":"locals","data":{"frame_index":0,"variables":[{"name":"counter","type_name":"u64","value":"1","available":true,"address":"0x100"}],"notices":[{"code":"no_variable_info","message":"v"}]}}"#
    );
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("json"),
        locals["structuredContent"]
    );

    // continue -> stopped event: "reason" stays before "location", "version" stripped.
    let stopped = call(&mut server, "continue", &json!({}));
    assert_eq!(stopped["isError"], false, "{stopped}");
    let text = stopped["content"][0]["text"].as_str().expect("text");
    assert!(!text.contains('\n'), "stopped text not single-line: {text}");
    assert_eq!(
        text,
        r#"{"stopped":{"reason":"breakpoint","thread_id":7,"location":{"file":"main.rs","line":10},"notices":[{"code":"source_stale","message":"s"}]}}"#
    );
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("json"),
        stopped["structuredContent"]
    );

    // error reply: "code" before "message" before "detail", detail keeps child key order.
    let err = call(&mut server, "print", &json!({"expression": "missing"}));
    assert_eq!(err["isError"], true, "{err}");
    let text = err["content"][0]["text"].as_str().expect("text");
    assert!(!text.contains('\n'), "error text not single-line: {text}");
    assert_eq!(
        text,
        r#"{"error":{"code":"variable_not_found","message":"not found","detail":{"remedy":"check name","variable":"missing"}}}"#
    );
    assert_eq!(serde_json::from_str::<Value>(text).expect("json"), err["structuredContent"]);

    // quit with program_output appended cleanly.
    let quit = call(&mut server, "quit", &json!({}));
    assert_eq!(quit["isError"], false, "{quit}");
    let text = quit["content"][0]["text"].as_str().expect("text");
    assert!(!text.contains('\n'), "quit text not single-line: {text}");
    assert_eq!(
        text,
        r#"{"type":"quit","data":{"action":"killed","pid":42},"program_output":"done\n"}"#
    );
    assert_eq!(serde_json::from_str::<Value>(text).expect("json"), quit["structuredContent"]);
}

/// The release sets this version by hand (CONTRIBUTING.md, "Releasing").
#[test]
fn registry_entry_names_this_version()
{
    let entry: Value = serde_json::from_str(include_str!("../server.json")).expect("server.json is JSON");
    assert_eq!(entry["version"], env!("CARGO_PKG_VERSION"));
}
