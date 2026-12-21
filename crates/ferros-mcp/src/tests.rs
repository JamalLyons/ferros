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
    "print",
    "expand_value",
    "quit",
];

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
